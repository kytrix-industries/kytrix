use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use i18n::{locale::Locale, translate::Translate};
use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    venue::{CapabilityId, VenueId, VenueRoute},
};
use proptest::prelude::*;
use smol_str::SmolStr;
use ui::{
    app::{FrameOutcome, LocalLayer},
    color::Color,
    event::{InputKind, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend, dump_dom_nodes},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    theme::{PANEL_BACKDROP_BLUR_PX, ThemeConfig, ThemeSignal},
    tree::WindowId,
};
use widget::{
    contract::{
        DetachMode, DetachPreview, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit,
    },
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    identity::WidgetId,
    instrument_tabs::{
        DefaultTabConfig, InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot,
        InstrumentTabs, InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
    },
    pane::{
        drag::{DragOrigin, FLOATING_PANE_OPACITY, PaneDragPhase},
        lifecycle::{
            PANE_ENTER_SCALE_FROM, PANE_EXIT_SCALE_TO, PaneClosePhase, PaneEnterPhase,
            SplitAnimKind,
        },
        tree::{DockZone, SplitPlacement, SplitTree},
        workspace::{SASH_THICKNESS_PX, WorkspaceManager},
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WidgetConfigSchemaVersion,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::WidgetHost,
    tab_strip::PaneTabStrip,
};

struct UnmountCounter(AtomicUsize);

struct ColorBlockWidget<const RGB: u32>;

macro_rules! impl_color_widget {
    ($rgb:literal, $id:literal) => {
        impl Widget for ColorBlockWidget<$rgb> {
            type Config = ();
            type Warm = ();

            const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
                WidgetId::new_static($id),
                "widget.names.news",
                WidgetCategory::Intelligence,
                IconName::Info,
                WidgetConfigSchemaVersion::V1,
            );

            fn mount(
                init: WidgetInit<Self::Config, Self::Warm>,
                ctx: &mut WidgetContext<'_>,
            ) -> Self {
                ctx.ui.mount_box(
                    init.body_slot,
                    LayoutStyle::default().fill(),
                    VisualStyle::default().with_background(Color::hex($rgb)),
                );
                Self
            }

            fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
                if let Some(counter) = ctx.host.service::<UnmountCounter>() {
                    counter.0.fetch_add(1, Ordering::SeqCst);
                }
            }

            fn config(&self) -> Self::Config {}
        }
    };
}

impl_color_widget!(0xD93848, "test.red_block");
impl_color_widget!(0x246BCE, "test.blue_block");
impl_color_widget!(0x2CA36E, "test.green_block");
impl_color_widget!(0xD69E2E, "test.amber_block");

struct MockTabbedBody;

impl InstrumentTabBehavior for MockTabbedBody {
    type TabConfig = DefaultTabConfig;
    type TabWarm = ();

    fn activate_tab(
        &mut self,
        _slot: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn deactivate_tab(
        &mut self,
        _slot: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

struct MockTabbedWidget {
    tabs: InstrumentTabs<DefaultTabConfig, ()>,
    body: MockTabbedBody,
    reject_merge: bool,
}

impl MockTabbedWidget {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::Candlesticks);

    fn tabs(&self) -> &InstrumentTabs<DefaultTabConfig, ()> {
        &self.tabs
    }

    fn tab_strip(&self) -> &PaneTabStrip {
        self.tabs.strip()
    }

    fn set_reject_merge(&mut self, reject: bool) {
        self.reject_merge = reject;
    }

    fn replace_tab_selection(
        &mut self,
        tab_id: &TabId,
        selection: InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        self.tabs
            .replace_tab_selection(tab_id, selection, true, &mut self.body, ctx)
    }

    fn add_tab(
        &mut self,
        selection: Option<InstrumentSelection>,
        pinned: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> TabId {
        self.tabs
            .add_tab(selection, pinned, true, &mut self.body, ctx)
    }
}

impl Widget for MockTabbedWidget {
    type Config = InstrumentTabsConfig<DefaultTabConfig>;
    type Warm = InstrumentTabsWarm<()>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.tabbed_drag"),
        "widget.names.candlestick",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        ctx.ui.mount_box(
            init.body_slot,
            LayoutStyle::default().fill(),
            VisualStyle::default().with_background(Color::hex(0x2B3345)),
        );
        let mut body = MockTabbedBody;
        let tabs = InstrumentTabs::mount(
            init.header_slot,
            init.config,
            init.warm,
            InstrumentTabsOptions {
                widget_id: Self::DESCRIPTOR.id,
                capability: Self::CAPABILITY,
                allow_duplicate_instruments: true,
            },
            &mut body,
            ctx,
        );
        Self {
            tabs,
            body,
            reject_merge: false,
        }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.poll_async(&mut self.body, ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_theme_or_locale(&mut self.body, ctx);
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.tabs
            .on_follow_instrument(selection, &mut self.body, ctx)
    }

    fn peek_detach(&self, token: &str) -> Option<DetachProbe> {
        self.tabs.peek_detach(token)
    }

    fn can_accept_merge(&self, probe: &DetachProbe, ctx: &WidgetContext<'_>) -> bool {
        !self.reject_merge && self.tabs.can_accept_merge(probe, &self.body, ctx)
    }

    fn detach_item(
        &mut self,
        token: &str,
        mode: DetachMode,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<DetachedItem> {
        self.tabs.detach_item(token, mode, &mut self.body, ctx)
    }

    fn accept_merge(
        &mut self,
        payload: Box<dyn std::any::Any>,
        drop_pos: LogicalPoint,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        if self.reject_merge {
            return false;
        }
        self.tabs
            .accept_merge(payload, drop_pos, &mut self.body, ctx)
    }

    fn config(&self) -> Self::Config {
        self.tabs.config()
    }

    fn dehydrate(&mut self, ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        self.tabs.dehydrate(&mut self.body, ctx)
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.unmount(&mut self.body, ctx);
    }
}

fn tabbed_pane_spec(
    id: &'static str,
    tabs: Vec<InstrumentTabEntry<DefaultTabConfig>>,
    active_tab: usize,
) -> PaneSpec {
    let cfg = InstrumentTabsConfig { tabs, active_tab };
    PaneSpec {
        id: PaneId::new_static(id),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("test.tabbed_drag"),
            config: Some(VersionedWidgetConfig::encode(&cfg).expect("encode cfg")),
        },
        follow_group: None,
    }
}

fn test_translate() -> Translate {
    let store = i18n_locales::catalog::embedded();
    Translate::new(store, Locale::En)
}

fn make_selection(ch: char) -> InstrumentSelection {
    let raw = format!("listing-id/v1/{}", ch.to_string().repeat(64));
    InstrumentSelection::new(ListingKey::new(
        VenueRoute::new(VenueId::Binance, "perp"),
        raw,
    ))
}

fn pane_spec_with(id: &'static str, widget_id: &'static str) -> PaneSpec {
    PaneSpec {
        id: PaneId::new_static(id),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static(widget_id),
            config: None,
        },
        follow_group: None,
    }
}

fn two_pane_layout(ratio: f32) -> WorkspaceLayout {
    WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::clamped(ratio),
        head: Box::new(WorkspaceLayout::Pane {
            pane: pane_spec_with("p-left", "test.red_block"),
        }),
        tail: Box::new(WorkspaceLayout::Pane {
            pane: pane_spec_with("p-right", "test.blue_block"),
        }),
    }
}

fn three_pane_layout() -> WorkspaceLayout {
    WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::clamped(0.45),
        head: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::clamped(0.40),
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-tl", "test.red_block"),
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-bl", "test.green_block"),
            }),
        }),
        tail: Box::new(WorkspaceLayout::Pane {
            pane: pane_spec_with("p-right", "test.blue_block"),
        }),
    }
}

fn three_pane_nested_right_layout() -> WorkspaceLayout {
    WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::HALF,
        head: Box::new(WorkspaceLayout::Pane {
            pane: pane_spec_with("p-a", "test.red_block"),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-b", "test.blue_block"),
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-c", "test.green_block"),
            }),
        }),
    }
}

fn four_pane_grid_layout() -> WorkspaceLayout {
    WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::HALF,
        head: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-a", "test.red_block"),
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-b", "test.blue_block"),
            }),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-c", "test.green_block"),
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-d", "test.amber_block"),
            }),
        }),
    }
}

fn six_pane_layout() -> WorkspaceLayout {
    WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::clamped(0.5),
        head: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-l1", "test.red_block"),
            }),
            tail: Box::new(WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: pane_spec_with("p-l2", "test.blue_block"),
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: pane_spec_with("p-l3", "test.green_block"),
                }),
            }),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-r1", "test.amber_block"),
            }),
            tail: Box::new(WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: pane_spec_with("p-r2", "test.red_block"),
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: pane_spec_with("p-r3", "test.blue_block"),
                }),
            }),
        }),
    }
}

struct DragHarness {
    _rt: tokio::runtime::Runtime,
    headless: HeadlessApp,
    win: WindowId,
    host: WidgetHost,
    registry: WidgetRegistry,
    manager: WorkspaceManager,
}

impl DragHarness {
    fn build(layout: WorkspaceLayout) -> Self {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let win = headless
            .create_window(
                "Pane Drag Test",
                LogicalSize::new(px(1200.0), px(800.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        let theme = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
        let host = WidgetHost::new(
            headless.reactive_mut(),
            rt.handle().clone(),
            Dispatcher::new(),
            theme,
            test_translate(),
        );
        let mut registry = WidgetRegistry::new();
        registry
            .register_widget::<ColorBlockWidget<0xD93848>>()
            .expect("reg red");
        registry
            .register_widget::<ColorBlockWidget<0x246BCE>>()
            .expect("reg blue");
        registry
            .register_widget::<ColorBlockWidget<0x2CA36E>>()
            .expect("reg green");
        registry
            .register_widget::<MockTabbedWidget>()
            .expect("reg tabbed");

        let canvas = {
            let th = host.current_theme(headless.reactive());
            let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
            CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
        };
        let doc = WorkspacesDocument {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            entries: vec![WorkspaceEntry {
                id: WorkspaceId::new_static("ws-drag"),
                name: SmolStr::new_static("Drag"),
                layout,
            }],
            active: Some(WorkspaceId::new_static("ws-drag")),
            widget_defaults: Default::default(),
        };
        let manager = {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            WorkspaceManager::mount(
                window,
                reactive,
                canvas,
                doc,
                &registry,
                &host,
                FollowMissingTabPolicy::PreviewSlot,
            )
        };
        let mut h = Self {
            _rt: rt,
            headless,
            win,
            host,
            registry,
            manager,
        };
        h.step_frame(16.0);
        h
    }

    fn step_frame(&mut self, dt_ms: f64) -> FrameOutcome {
        let out = self.headless.step_window(self.win, dt_ms).expect("step");
        let (window, reactive) = self
            .headless
            .window_and_reactive_mut(self.win)
            .expect("win");
        self.manager
            .tick_pending(window, reactive, &self.registry, &self.host);
        out
    }

    fn tick_and_render(&mut self, dt_ms: f64) -> FrameOutcome {
        {
            let (window, reactive) = self
                .headless
                .window_and_reactive_mut(self.win)
                .expect("win");
            self.manager
                .tick_pending(window, reactive, &self.registry, &self.host);
        }
        self.headless.step_window(self.win, dt_ms).expect("step")
    }

    fn pump_until_settled(&mut self, max_frames: usize) {
        for _ in 0..max_frames {
            self.step_frame(16.6);
            let win = self.headless.window(self.win).expect("win");
            if !self.manager.is_animating(win) {
                break;
            }
        }
        self.step_frame(16.6);
    }

    fn pane_rect(&self, pane_id: &PaneId) -> LogicalRect {
        let node = self
            .manager
            .stage()
            .pane_container(pane_id)
            .expect("pane container");
        self.headless
            .window(self.win)
            .expect("win")
            .node_geometry(node)
            .expect("geom")
            .world_rect
    }

    fn pane_drag_point(&self, pane_id: &PaneId) -> LogicalPoint {
        let nodes = self
            .manager
            .stage()
            .pane_chrome_nodes(pane_id)
            .expect("pane chrome nodes");
        let win = self.headless.window(self.win).expect("win");
        if let Some(geom) = win.node_geometry(nodes.drag_handle)
            && geom.world_rect.size.width.value() > 0.5
            && geom.world_rect.size.height.value() > 0.5
        {
            return geom.world_rect.center();
        }
        let r = self.pane_rect(pane_id);
        LogicalPoint::new(px(r.origin.x.value() + 14.0), px(r.origin.y.value() + 14.0))
    }

    fn pointer_down(&mut self, pos: LogicalPoint) {
        self.headless.inject_input(
            self.win,
            InputKind::PointerDown {
                position: pos,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        self.tick_and_render(16.0);
    }

    fn pointer_move(&mut self, pos: LogicalPoint) -> FrameOutcome {
        self.headless.inject_input(
            self.win,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::empty(),
            },
        );
        self.tick_and_render(16.0)
    }

    fn pointer_up(&mut self, pos: LogicalPoint) -> FrameOutcome {
        self.headless.inject_input(
            self.win,
            InputKind::PointerUp {
                position: pos,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        self.tick_and_render(16.0)
    }
}

struct LifecycleHarness {
    _rt: tokio::runtime::Runtime,
    headless: HeadlessApp,
    win: WindowId,
    host: WidgetHost,
    registry: WidgetRegistry,
    manager: WorkspaceManager,
    unmounts: Arc<UnmountCounter>,
}

impl LifecycleHarness {
    fn build(layout: WorkspaceLayout) -> Self {
        Self::build_with_size(layout, LogicalSize::new(px(1200.0), px(800.0)))
    }

    fn build_with_size(layout: WorkspaceLayout, size: LogicalSize) -> Self {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let win = headless
            .create_window("Pane Lifecycle Test", size, ScaleFactor::ONE)
            .expect("win");
        let theme = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
        let host = WidgetHost::new(
            headless.reactive_mut(),
            rt.handle().clone(),
            Dispatcher::new(),
            theme,
            test_translate(),
        );
        let unmounts = Arc::new(UnmountCounter(AtomicUsize::new(0)));
        host.services.insert(Arc::clone(&unmounts));

        let mut registry = WidgetRegistry::new();
        registry
            .register_widget::<ColorBlockWidget<0xD93848>>()
            .expect("reg red");
        registry
            .register_widget::<ColorBlockWidget<0x246BCE>>()
            .expect("reg blue");
        registry
            .register_widget::<ColorBlockWidget<0x2CA36E>>()
            .expect("reg green");
        registry
            .register_widget::<ColorBlockWidget<0xD69E2E>>()
            .expect("reg amber");
        registry
            .register_widget::<MockTabbedWidget>()
            .expect("reg tabbed");

        let canvas = {
            let th = host.current_theme(headless.reactive());
            let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
            CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
        };
        let doc = WorkspacesDocument {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            entries: vec![WorkspaceEntry {
                id: WorkspaceId::new_static("ws-life"),
                name: SmolStr::new_static("Lifecycle"),
                layout,
            }],
            active: Some(WorkspaceId::new_static("ws-life")),
            widget_defaults: Default::default(),
        };
        let manager = {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            WorkspaceManager::mount(
                window,
                reactive,
                canvas,
                doc,
                &registry,
                &host,
                FollowMissingTabPolicy::PreviewSlot,
            )
        };
        let mut h = Self {
            _rt: rt,
            headless,
            win,
            host,
            registry,
            manager,
            unmounts,
        };
        h.step_frame(16.0);
        h
    }

    fn step_frame(&mut self, dt_ms: f64) -> FrameOutcome {
        let out = self.headless.step_window(self.win, dt_ms).expect("step");
        let (window, reactive) = self
            .headless
            .window_and_reactive_mut(self.win)
            .expect("win");
        self.manager
            .tick_pending(window, reactive, &self.registry, &self.host);
        out
    }

    fn tick_and_render(&mut self, dt_ms: f64) -> FrameOutcome {
        {
            let (window, reactive) = self
                .headless
                .window_and_reactive_mut(self.win)
                .expect("win");
            self.manager
                .tick_pending(window, reactive, &self.registry, &self.host);
        }
        self.headless.step_window(self.win, dt_ms).expect("step")
    }

    fn pump_until_settled(&mut self, max_frames: usize) -> usize {
        let mut frames = 0;
        for _ in 0..max_frames {
            self.step_frame(16.6);
            frames += 1;
            let win = self.headless.window(self.win).expect("win");
            if !self.manager.is_animating(win) {
                break;
            }
        }
        self.step_frame(16.6);
        frames
    }

    fn split(
        &mut self,
        target: &PaneId,
        orientation: SplitOrientation,
        placement: SplitPlacement,
    ) -> Option<PaneId> {
        let (window, reactive) = self
            .headless
            .window_and_reactive_mut(self.win)
            .expect("win");
        let mut env =
            widget::pane::workspace::StageEnv::new(window, reactive, &self.registry, &self.host);
        self.manager
            .split_pane(target, orientation, placement, &mut env)
    }

    fn close(&mut self, pane_id: &PaneId) -> bool {
        let (window, reactive) = self
            .headless
            .window_and_reactive_mut(self.win)
            .expect("win");
        self.manager
            .close_pane(pane_id, window, reactive, &self.host)
    }

    fn pane_rect(&self, pane_id: &PaneId) -> LogicalRect {
        let node = self
            .manager
            .stage()
            .pane_container(pane_id)
            .expect("pane container");
        self.headless
            .window(self.win)
            .expect("win")
            .node_geometry(node)
            .expect("geom")
            .world_rect
    }

    fn unmount_count(&self) -> usize {
        self.unmounts.0.load(Ordering::SeqCst)
    }

    fn pointer_move(&mut self, pos: LogicalPoint) -> FrameOutcome {
        let w = self.headless.window_mut(self.win).expect("win");
        let _ = w.handle_input(&InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::default(),
        });
        self.tick_and_render(16.0)
    }

    fn pointer_up(&mut self, pos: LogicalPoint) -> FrameOutcome {
        let w = self.headless.window_mut(self.win).expect("win");
        let _ = w.handle_input(&InputKind::PointerUp {
            position: pos,
            button: PointerButton::Primary,
            modifiers: Modifiers::default(),
        });
        self.tick_and_render(16.0)
    }
}

fn arb_split_ops() -> impl Strategy<Value = Vec<(usize, bool, bool, f32)>> {
    prop::collection::vec(
        (0usize..16, any::<bool>(), any::<bool>(), 0.15f32..0.85f32),
        0..7,
    )
}

proptest! {
    #[test]
    fn prop_split_tree_compute_pane_rects_partition_conservation(
        ops in arb_split_ops(),
        vw in 400.0f32..2400.0,
        vh in 300.0f32..1600.0,
    ) {
        let mut tree = SplitTree::single(PaneId::new_static("p0"));
        for (idx, (pick, horiz, before, ratio)) in ops.into_iter().enumerate() {
            let ids = tree.pane_ids();
            let target = ids[pick % ids.len()].clone();
            let orient = if horiz { SplitOrientation::Horizontal } else { SplitOrientation::Vertical };
            let place = if before { SplitPlacement::Before } else { SplitPlacement::After };
            let new_id = PaneId::new(format!("p{}", idx + 1));
            if let Some(sid) = tree.split_pane(&target, orient, place, new_id) {
                tree.set_ratio(sid, SplitRatio::clamped(ratio));
            }
        }
        let root = LogicalRect::new(px(10.0), px(20.0), px(vw), px(vh));
        let rects = tree.compute_pane_rects(root, SASH_THICKNESS_PX);
        let ids = tree.pane_ids();
        prop_assert_eq!(rects.len(), ids.len());

        let mut total_pane_area = 0.0f64;
        for id in &ids {
            let r = rects[id];
            prop_assert!(r.origin.x.value() >= root.origin.x.value() - 1e-3);
            prop_assert!(r.origin.y.value() >= root.origin.y.value() - 1e-3);
            prop_assert!(r.origin.x.value() + r.size.width.value() <= root.origin.x.value() + root.size.width.value() + 1e-2);
            prop_assert!(r.origin.y.value() + r.size.height.value() <= root.origin.y.value() + root.size.height.value() + 1e-2);
            total_pane_area += f64::from(r.size.width.value()) * f64::from(r.size.height.value());

            if tree.is_split() {
                prop_assert!(tree.parent_split_of(id).is_some());
            } else {
                prop_assert!(tree.parent_split_of(id).is_none());
            }
        }

        for i in 0..ids.len() {
            let a = rects[&ids[i]];
            for j in (i + 1)..ids.len() {
                let b = rects[&ids[j]];
                let overlap_x = (a.origin.x.value() + a.size.width.value()).min(b.origin.x.value() + b.size.width.value())
                    - a.origin.x.value().max(b.origin.x.value());
                let overlap_y = (a.origin.y.value() + a.size.height.value()).min(b.origin.y.value() + b.size.height.value())
                    - a.origin.y.value().max(b.origin.y.value());
                prop_assert!(overlap_x <= 1e-2 || overlap_y <= 1e-2);
            }
        }

        let root_area = f64::from(vw) * f64::from(vh);
        prop_assert!(total_pane_area <= root_area + 1.0);
        if ids.len() == 1 {
            prop_assert!((total_pane_area - root_area).abs() <= 1e-2);
        }
    }
}

#[test]
fn pane_drag_guards_single_pane_and_maximized_state() {
    let mut single = DragHarness::build(WorkspaceLayout::Pane {
        pane: pane_spec_with("only", "test.red_block"),
    });
    let only = PaneId::new_static("only");
    let start = single.pane_drag_point(&only);
    single.pointer_down(start);
    single.pointer_move(LogicalPoint::new(
        px(start.x.value() + 80.0),
        px(start.y.value() + 40.0),
    ));
    let snap = single
        .manager
        .drag_state(single.headless.window(single.win).expect("win"));
    assert_eq!(snap.phase, PaneDragPhase::Idle);
    assert!(!single.manager.is_dragging());

    let mut two = DragHarness::build(two_pane_layout(0.5));
    let left = PaneId::new_static("p-left");
    {
        let (window, reactive) = two.headless.window_and_reactive_mut(two.win).expect("win");
        assert!(
            two.manager
                .stage_mut()
                .toggle_maximize(&left, window, reactive, &two.host)
        );
    }
    two.step_frame(16.0);
    let max_start = two.pane_drag_point(&left);
    two.pointer_down(max_start);
    two.pointer_move(LogicalPoint::new(
        px(max_start.x.value() + 90.0),
        px(max_start.y.value() + 50.0),
    ));
    let max_snap = two
        .manager
        .drag_state(two.headless.window(two.win).expect("win"));
    assert_eq!(max_snap.phase, PaneDragPhase::Idle);
    assert!(!two.manager.is_dragging());
}

#[test]
fn pane_drag_lifts_exact_1to1_live_node_with_smooth_reflow() {
    let mut h = DragHarness::build(two_pane_layout(0.4));
    let left = PaneId::new_static("p-left");
    let right = PaneId::new_static("p-right");

    let left_node_before = h.manager.stage().pane_container(&left).expect("left node");
    let left_rect_before = h.pane_rect(&left);
    let right_rect_before = h.pane_rect(&right);
    let start = h.pane_drag_point(&left);

    h.pointer_down(start);
    let grab_pos = LogicalPoint::new(px(start.x.value() + 120.0), px(start.y.value() + 65.0));
    h.pointer_move(grab_pos);

    let win = h.headless.window(h.win).expect("win");
    assert_eq!(
        h.manager.stage().pane_container(&left),
        Some(left_node_before)
    );
    assert_eq!(
        win.parent(left_node_before),
        Some(h.manager.stage().floating_pane_host_node())
    );
    let state0 = h.manager.drag_state(win);
    assert_eq!(state0.phase, PaneDragPhase::DraggingPane);
    let float0 = state0.floating_rect.expect("floating rect");
    assert!((float0.size.width.value() - left_rect_before.size.width.value()).abs() <= 1.0);
    assert!((float0.size.height.value() - left_rect_before.size.height.value()).abs() <= 1.0);
    assert!((float0.origin.x.value() - (left_rect_before.origin.x.value() + 120.0)).abs() <= 1.0);
    assert!((float0.origin.y.value() - (left_rect_before.origin.y.value() + 65.0)).abs() <= 1.0);

    let move_out = h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(grab_pos.x.value() + 4.0), px(grab_pos.y.value() + 4.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(move_out.cursor, Cursor::Grabbing);

    let mut saw_mid_reflow = false;
    for _ in 0..32 {
        h.step_frame(16.6);
        let right_now = h.pane_rect(&right);
        if right_now.size.width.value() > right_rect_before.size.width.value() + 20.0
            && right_now.size.width.value() < 1180.0
        {
            saw_mid_reflow = true;
        }
    }
    assert!(saw_mid_reflow);

    let right_final = h.pane_rect(&right);
    assert!((right_final.size.width.value() - 1200.0).abs() <= 2.0);
    let state_settled = h.manager.drag_state(h.headless.window(h.win).expect("win"));
    assert!((state_settled.floating_opacity - FLOATING_PANE_OPACITY).abs() <= 0.03);
}

#[test]
fn pane_drag_steady_state_runs_strictly_on_motion_only_fast_path() {
    let mut h = DragHarness::build(three_pane_layout());
    let tl = PaneId::new_static("p-tl");
    let bl = PaneId::new_static("p-bl");
    let right = PaneId::new_static("p-right");

    let start = h.pane_drag_point(&tl);
    h.pointer_down(start);
    let r_right = h.pane_rect(&right);
    h.pointer_move(LogicalPoint::new(
        px(r_right.origin.x.value() + 40.0),
        px(r_right.origin.y.value() + 200.0),
    ));
    h.pump_until_settled(35);

    let r_bl = h.pane_rect(&bl);
    let r_right = h.pane_rect(&right);
    let sweep = [
        LogicalPoint::new(
            px(r_right.origin.x.value() + 25.0),
            px(r_right.origin.y.value() + 400.0),
        ),
        LogicalPoint::new(
            px(r_right.origin.x.value() + 30.0),
            px(r_right.origin.y.value() + 410.0),
        ),
        LogicalPoint::new(
            px(r_right.origin.x.value() + r_right.size.width.value() * 0.5),
            px(r_right.origin.y.value() + 30.0),
        ),
        LogicalPoint::new(
            px(r_right.origin.x.value() + r_right.size.width.value() * 0.5),
            px(r_right.origin.y.value() + r_right.size.height.value() * 0.5),
        ),
        LogicalPoint::new(
            px(r_right.origin.x.value() + r_right.size.width.value() - 25.0),
            px(r_right.origin.y.value() + 350.0),
        ),
        LogicalPoint::new(
            px(r_right.origin.x.value() + r_right.size.width.value() * 0.5),
            px(r_right.origin.y.value() + r_right.size.height.value() - 25.0),
        ),
        LogicalPoint::new(
            px(r_bl.origin.x.value() + 40.0),
            px(r_bl.origin.y.value() + 300.0),
        ),
        LogicalPoint::new(
            px(r_bl.origin.x.value() + r_bl.size.width.value() * 0.5),
            px(r_bl.origin.y.value() + r_bl.size.height.value() * 0.5),
        ),
        LogicalPoint::new(
            px(r_bl.origin.x.value() + r_bl.size.width.value() - 20.0),
            px(r_bl.origin.y.value() + 300.0),
        ),
        LogicalPoint::new(px(-40.0), px(-40.0)),
        LogicalPoint::new(
            px(r_right.origin.x.value() + 30.0),
            px(r_right.origin.y.value() + 250.0),
        ),
    ];

    let mut verified_frames = 0usize;
    for pt in sweep {
        let out = h.pointer_move(pt);
        if !out.idle {
            assert!(
                out.motion_only_update,
                "expected motion_only_update at {:?}",
                pt
            );
            assert!(!out.did_layout, "unexpected layout at {:?}", pt);
            assert!(!out.did_paint, "unexpected paint at {:?}", pt);
            verified_frames += 1;
        }
        for _ in 0..3 {
            let anim_out = h.tick_and_render(16.6);
            if !anim_out.idle {
                assert!(anim_out.motion_only_update);
                assert!(!anim_out.did_layout);
                assert!(!anim_out.did_paint);
                verified_frames += 1;
            }
        }
    }
    assert!(verified_frames >= 25);
}

#[test]
fn pane_drag_layering_floating_pane_above_drop_preview_gpu_readback() {
    let mut h = DragHarness::build(two_pane_layout(0.5));
    let left = PaneId::new_static("p-left");
    let right = PaneId::new_static("p-right");

    let win = h.headless.window(h.win).expect("win");
    let dom = dump_dom_nodes(win);
    let preview_z = dom
        .iter()
        .find(|n| n.id == h.manager.stage().drop_preview_node())
        .expect("drop preview node")
        .z_index;
    let floating_z = dom
        .iter()
        .find(|n| n.id == h.manager.stage().floating_pane_host_node())
        .expect("floating host node")
        .z_index;
    assert_eq!(preview_z, LocalLayer::Overlay as i32);
    assert_eq!(floating_z, LocalLayer::Hud as i32);
    assert!(floating_z > preview_z);

    let start = h.pane_drag_point(&left);
    h.pointer_down(start);
    let hover = LogicalPoint::new(px(200.0), px(300.0));
    h.pointer_move(hover);
    h.pump_until_settled(35);

    let state = h.manager.drag_state(h.headless.window(h.win).expect("win"));
    assert_eq!(state.preview_pane, Some(right));
    assert_eq!(state.preview_zone, Some(DockZone::Left));
    let float_rect = state.floating_rect.expect("float rect");
    let preview_rect = state.preview_rect.expect("preview rect");

    let img = h.headless.readback(h.win).expect("readback");
    let overlap_x = (float_rect.origin.x.value() + 120.0) as u32;
    let overlap_y = (float_rect.origin.y.value() + 160.0) as u32;
    let overlap_px = img.pixel_at(overlap_x, overlap_y);
    assert!(
        overlap_px[0] > overlap_px[2] + 30,
        "floating red pane must render on top of blue pane + preview, got {:?}",
        overlap_px
    );
    assert!(
        overlap_px[2] > 35,
        "floating pane must be translucent (~0.80) so underlying pane/preview shines through, got {:?}",
        overlap_px
    );

    let exposed_border_x =
        (preview_rect.origin.x.value() + preview_rect.size.width.value() - 1.0) as u32;
    let exposed_border_y = (preview_rect.origin.y.value() + 30.0) as u32;
    let border_px = img.pixel_at(exposed_border_x, exposed_border_y);
    assert!(border_px[0] > 100 && border_px[1] > 100);
}

#[test]
fn drop_preview_same_pane_morphs_smoothly_without_overshoot_and_cross_pane_resets_fade() {
    let mut h = DragHarness::build(three_pane_layout());
    let tl = PaneId::new_static("p-tl");
    let bl = PaneId::new_static("p-bl");
    let right = PaneId::new_static("p-right");

    let start = h.pane_drag_point(&tl);
    h.pointer_down(start);
    let r_right = h.pane_rect(&right);
    let right_left_pt = LogicalPoint::new(
        px(r_right.origin.x.value() + 25.0),
        px(r_right.origin.y.value() + 400.0),
    );
    h.pointer_move(right_left_pt);
    h.pump_until_settled(35);

    let rect_left = h
        .manager
        .drag_state(h.headless.window(h.win).expect("win"))
        .preview_rect
        .expect("left rect");

    let right_top_pt = LogicalPoint::new(
        px(r_right.origin.x.value() + r_right.size.width.value() * 0.5),
        px(r_right.origin.y.value() + 25.0),
    );
    h.pointer_move(right_top_pt);
    let mid_state = h.manager.drag_state(h.headless.window(h.win).expect("win"));
    assert_eq!(mid_state.preview_zone, Some(DockZone::Top));
    let mid_rect = mid_state.preview_rect.expect("mid morph rect");
    assert!(mid_rect.size.width.value() > rect_left.size.width.value() + 1.0);
    assert!(mid_rect.size.height.value() < rect_left.size.height.value() - 1.0);

    let target_w = r_right.size.width.value() - 8.0;
    let target_h = r_right.size.height.value() * 0.5 - 8.0;
    for _ in 0..25 {
        h.tick_and_render(16.6);
        if let Some(cur) = h
            .manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .preview_rect
        {
            assert!(cur.size.width.value() <= target_w + 1.0);
            assert!(cur.size.height.value() >= target_h - 1.0);
        }
    }

    let r_bl = h.pane_rect(&bl);
    let bl_right_pt = LogicalPoint::new(
        px(r_bl.origin.x.value() + r_bl.size.width.value() - 25.0),
        px(r_bl.origin.y.value() + 400.0),
    );
    h.pointer_move(bl_right_pt);
    let cross_state = h.manager.drag_state(h.headless.window(h.win).expect("win"));
    assert_eq!(cross_state.preview_pane, Some(bl));
    assert_eq!(cross_state.preview_zone, Some(DockZone::Right));
    assert!(cross_state.preview_opacity < 0.85);
    let cross_rect = cross_state.preview_rect.expect("cross rect");
    let expected_bl_x = r_bl.origin.x.value() + r_bl.size.width.value() * 0.5 + 4.0;
    assert!(
        (cross_rect.origin.x.value() - expected_bl_x).abs() <= 1.5,
        "cross-pane preview must reset directly to target pane without flying across screen"
    );

    h.pump_until_settled(20);
    assert!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .preview_opacity
            > 0.98
    );

    h.pointer_move(LogicalPoint::new(px(-50.0), px(-50.0)));
    h.pump_until_settled(20);
    let out_state = h.manager.drag_state(h.headless.window(h.win).expect("win"));
    assert!(out_state.preview_opacity <= 0.01);
    assert!(out_state.preview_rect.is_none());
}

#[test]
fn pane_drag_cancel_and_mid_reflow_cancel_smoothly_restore_layout() {
    let mut h = DragHarness::build(two_pane_layout(0.35));
    let left = PaneId::new_static("p-left");
    let right = PaneId::new_static("p-right");
    let tree_before = h.manager.stage().tree().clone();
    let left_rect_before = h.pane_rect(&left);
    let start = h.pane_drag_point(&left);

    h.pointer_down(start);
    h.pointer_move(LogicalPoint::new(
        px(start.x.value() + 260.0),
        px(start.y.value() + 120.0),
    ));
    h.pump_until_settled(30);

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .stage_mut()
                .cancel_pane_drag(window, reactive, &h.host)
        );
    }
    let settling = h.manager.drag_state(h.headless.window(h.win).expect("win"));
    assert_eq!(settling.phase, PaneDragPhase::SettlingCancel);
    h.step_frame(32.0);
    let mid_cancel = h.manager.drag_state(h.headless.window(h.win).expect("win"));
    assert_eq!(mid_cancel.phase, PaneDragPhase::SettlingCancel);
    assert!(mid_cancel.floating_rect.is_some());

    h.pump_until_settled(35);
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::Idle
    );
    assert_eq!(h.manager.stage().tree(), &tree_before);
    let left_restored = h.pane_rect(&left);
    assert!((left_restored.origin.x.value() - left_rect_before.origin.x.value()).abs() <= 1.5);
    assert!((left_restored.size.width.value() - left_rect_before.size.width.value()).abs() <= 1.5);

    h.pointer_down(start);
    h.pointer_move(LogicalPoint::new(
        px(start.x.value() + 180.0),
        px(start.y.value() + 90.0),
    ));
    h.step_frame(32.0);
    let mid_right = h.pane_rect(&right);
    assert!(mid_right.size.width.value() < 1190.0);
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .stage_mut()
                .cancel_pane_drag(window, reactive, &h.host)
        );
    }
    h.pump_until_settled(35);
    assert_eq!(h.manager.stage().tree(), &tree_before);
    assert!(
        (h.pane_rect(&left).size.width.value() - left_rect_before.size.width.value()).abs() <= 1.5
    );
}

#[test]
fn pane_drag_split_drop_and_fast_drop_land_on_exact_target_rect() {
    let mut h = DragHarness::build(three_pane_layout());
    let tl = PaneId::new_static("p-tl");
    let right = PaneId::new_static("p-right");

    let start = h.pane_drag_point(&tl);
    h.pointer_down(start);
    let r_right = h.pane_rect(&right);
    let drop_pt = LogicalPoint::new(
        px(r_right.origin.x.value() + r_right.size.width.value() * 0.5),
        px(r_right.origin.y.value() + r_right.size.height.value() - 30.0),
    );
    h.pointer_move(drop_pt);
    h.pump_until_settled(30);
    h.pointer_up(drop_pt);

    let settling = h.manager.drag_state(h.headless.window(h.win).expect("win"));
    assert_eq!(settling.phase, PaneDragPhase::SettlingSplit);
    h.pump_until_settled(35);

    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::Idle
    );
    let tl_landed = h.pane_rect(&tl);
    let right_landed = h.pane_rect(&right);
    assert!(tl_landed.origin.y.value() > right_landed.origin.y.value() + 100.0);
    assert!((tl_landed.size.height.value() - right_landed.size.height.value()).abs() <= 2.0);
    assert!((tl_landed.size.width.value() - right_landed.size.width.value()).abs() <= 2.0);

    let mut fast = DragHarness::build(two_pane_layout(0.35));
    let f_left = PaneId::new_static("p-left");
    let f_right = PaneId::new_static("p-right");
    let f_start = fast.pane_drag_point(&f_left);
    fast.pointer_down(f_start);
    let fast_drop = LogicalPoint::new(px(1140.0), px(400.0));
    fast.pointer_move(fast_drop);
    fast.step_frame(32.0);
    fast.pointer_up(fast_drop);
    fast.pump_until_settled(35);

    let left_after = fast.pane_rect(&f_left);
    let right_after = fast.pane_rect(&f_right);
    assert!(left_after.origin.x.value() > right_after.origin.x.value() + 400.0);
    assert!((left_after.size.width.value() - 598.0).abs() <= 2.5);
    assert!((right_after.size.width.value() - 598.0).abs() <= 2.5);
}

#[test]
fn pane_drag_center_swap_2pane_and_3pane_preserve_ratios() {
    let mut h2 = DragHarness::build(two_pane_layout(0.32));
    let left = PaneId::new_static("p-left");
    let right = PaneId::new_static("p-right");
    let left_w0 = h2.pane_rect(&left).size.width.value();
    let right_w0 = h2.pane_rect(&right).size.width.value();

    let start2 = h2.pane_drag_point(&left);
    h2.pointer_down(start2);
    let center2 = LogicalPoint::new(px(600.0), px(400.0));
    h2.pointer_move(center2);
    h2.pump_until_settled(30);
    assert_eq!(
        h2.manager
            .drag_state(h2.headless.window(h2.win).expect("win"))
            .preview_zone,
        Some(DockZone::CenterSwap)
    );
    h2.pointer_up(center2);
    assert_eq!(
        h2.manager
            .drag_state(h2.headless.window(h2.win).expect("win"))
            .phase,
        PaneDragPhase::SettlingSwap
    );
    h2.pump_until_settled(35);
    assert!((h2.pane_rect(&right).size.width.value() - left_w0).abs() <= 2.0);
    assert!((h2.pane_rect(&left).size.width.value() - right_w0).abs() <= 2.0);

    let mut h3 = DragHarness::build(three_pane_layout());
    let tl = PaneId::new_static("p-tl");
    let bl = PaneId::new_static("p-bl");
    let r3 = PaneId::new_static("p-right");
    let tl_r0 = h3.pane_rect(&tl);
    let bl_r0 = h3.pane_rect(&bl);
    let r3_r0 = h3.pane_rect(&r3);

    let start3 = h3.pane_drag_point(&tl);
    h3.pointer_down(start3);
    let center3 = LogicalPoint::new(
        px(r3_r0.origin.x.value() + r3_r0.size.width.value() * 0.5),
        px(r3_r0.origin.y.value() + r3_r0.size.height.value() * 0.5),
    );
    h3.pointer_move(center3);
    h3.pump_until_settled(30);
    h3.pointer_up(center3);
    h3.pump_until_settled(35);

    assert!((h3.pane_rect(&r3).size.width.value() - tl_r0.size.width.value()).abs() <= 2.0);
    assert!((h3.pane_rect(&r3).size.height.value() - tl_r0.size.height.value()).abs() <= 2.0);
    assert!((h3.pane_rect(&tl).size.width.value() - r3_r0.size.width.value()).abs() <= 2.0);
    assert!((h3.pane_rect(&bl).size.height.value() - bl_r0.size.height.value()).abs() <= 2.0);
}

#[test]
fn tab_drag_out_capsule_preview_split_and_cancel() {
    let mut h = DragHarness::build(WorkspaceLayout::Pane {
        pane: PaneSpec::empty(),
    });
    let pane_a = h.manager.stage().pane_ids()[0].clone();
    let tabbed_id = WidgetId::new_static("test.tabbed_drag");
    let second_tab: TabId = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(h.manager.set_pane_widget(
            &pane_a,
            &tabbed_id,
            window,
            reactive,
            &h.registry,
            &h.host
        ));
        let first = h
            .manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&pane_a)
            .expect("w")
            .tabs()
            .tab_ids()[0]
            .clone();
        assert_eq!(
            h.manager.stage_mut().with_pane_widget(
                &pane_a,
                window,
                reactive,
                &h.host,
                |any, ctx| {
                    any.downcast_mut::<MockTabbedWidget>()
                        .expect("w")
                        .replace_tab_selection(&first, make_selection('a'), ctx)
                },
            ),
            Some(true)
        );
        h.manager
            .stage_mut()
            .with_pane_widget(&pane_a, window, reactive, &h.host, |any, ctx| {
                any.downcast_mut::<MockTabbedWidget>().expect("w").add_tab(
                    Some(make_selection('b')),
                    true,
                    ctx,
                )
            })
            .expect("tab b")
    };
    h.step_frame(16.0);

    let start = LogicalPoint::new(px(120.0), px(14.0));
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager.stage_mut().begin_pane_drag(
            DragOrigin::Detach {
                source_pane: pane_a.clone(),
                token: SmolStr::new(second_tab.as_str()),
                preview: DetachPreview {
                    label: SmolStr::new_static("Tab B"),
                    leading_icon: None,
                    accented: false,
                    show_dot: false,
                },
                allow_split: true,
            },
            start,
            window,
            reactive,
            &h.host,
        );
    }
    h.pointer_move(LogicalPoint::new(px(1100.0), px(400.0)));
    h.pump_until_settled(25);
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::DraggingTab
    );
    assert_eq!(h.manager.stage().pane_count(), 1);
    let fast_move = h.pointer_move(LogicalPoint::new(px(1120.0), px(410.0)));
    assert!(fast_move.motion_only_update);
    assert!(!fast_move.did_layout);
    assert!(!fast_move.did_paint);

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .stage_mut()
                .cancel_pane_drag(window, reactive, &h.host)
        );
    }
    h.pump_until_settled(25);
    assert_eq!(h.manager.stage().pane_count(), 1);
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::Idle
    );

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager.stage_mut().begin_pane_drag(
            DragOrigin::Detach {
                source_pane: pane_a.clone(),
                token: SmolStr::new(second_tab.as_str()),
                preview: DetachPreview {
                    label: SmolStr::new_static("Tab B"),
                    leading_icon: None,
                    accented: false,
                    show_dot: false,
                },
                allow_split: true,
            },
            start,
            window,
            reactive,
            &h.host,
        );
    }
    let drop_pt = LogicalPoint::new(px(1120.0), px(400.0));
    h.pointer_move(drop_pt);
    h.pump_until_settled(20);
    h.pointer_up(drop_pt);
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::SettlingTabSplit
    );
    h.pump_until_settled(35);
    assert_eq!(h.manager.stage().pane_count(), 2);
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::Idle
    );
}

#[test]
fn pane_drag_preemption_theme_refresh_and_reduce_motion() {
    let mut h = DragHarness::build(two_pane_layout(0.5));
    let left = PaneId::new_static("p-left");
    let right = PaneId::new_static("p-right");
    let start = h.pane_drag_point(&left);

    h.pointer_down(start);
    h.pointer_move(LogicalPoint::new(px(900.0), px(400.0)));
    h.pump_until_settled(25);
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager.refresh_theme_or_locale(window, reactive, &h.host);
    }
    h.step_frame(16.0);
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::DraggingPane
    );
    assert!((h.pane_rect(&right).size.width.value() - 1200.0).abs() <= 2.0);
    let left_node = h.manager.stage().pane_container(&left).expect("left");
    assert_eq!(
        h.headless
            .window(h.win)
            .expect("win")
            .visual_style(left_node)
            .expect("vis")
            .backdrop_blur
            .0,
        0.0
    );

    h.pointer_up(LogicalPoint::new(px(1120.0), px(400.0)));
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::SettlingSplit
    );
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .open_gallery(&right, window, reactive, &h.registry, &h.host)
        );
    }
    h.step_frame(16.0);
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::Idle
    );
    assert_ne!(
        h.headless.window(h.win).expect("win").parent(left_node),
        Some(h.manager.stage().floating_pane_host_node())
    );

    let mut rm = DragHarness::build(two_pane_layout(0.5));
    {
        let (window, reactive) = rm.headless.window_and_reactive_mut(rm.win).expect("win");
        rm.host.theme.set_config(
            reactive,
            ThemeConfig {
                reduce_motion: true,
                ..ThemeConfig::default()
            },
        );
        window.set_reduce_motion(true);
    }
    let rm_left = PaneId::new_static("p-left");
    let rm_right = PaneId::new_static("p-right");
    let rm_start = rm.pane_drag_point(&rm_left);
    rm.pointer_down(rm_start);
    let rm_drop = LogicalPoint::new(px(900.0), px(740.0));
    rm.pointer_move(rm_drop);
    let rm_state = rm
        .manager
        .drag_state(rm.headless.window(rm.win).expect("win"));
    assert_eq!(rm_state.phase, PaneDragPhase::DraggingPane);
    assert!(!rm_state.is_animating);
    assert!((rm.pane_rect(&rm_right).size.width.value() - 1200.0).abs() <= 2.0);
    rm.pointer_up(rm_drop);
    let rm_done = rm
        .manager
        .drag_state(rm.headless.window(rm.win).expect("win"));
    assert_eq!(rm_done.phase, PaneDragPhase::Idle);
    assert!(!rm_done.is_animating);
    assert!(
        rm.pane_rect(&rm_left).origin.y.value() > rm.pane_rect(&rm_right).origin.y.value() + 200.0
    );
}

#[test]
fn pane_drag_only_via_left_handle_with_immediate_grabbing_and_negative_middle_guards() {
    let single = DragHarness::build(WorkspaceLayout::Pane {
        pane: pane_spec_with("only", "test.red_block"),
    });
    let only = PaneId::new_static("only");
    let only_nodes = single
        .manager
        .stage()
        .pane_chrome_nodes(&only)
        .expect("only chrome");
    assert!(
        single
            .headless
            .window(single.win)
            .expect("win")
            .layout_style(only_nodes.drag_handle)
            .expect("ls")
            .is_display_none()
    );

    let mut h = DragHarness::build(two_pane_layout(0.5));
    let left = PaneId::new_static("p-left");
    let left_nodes = h
        .manager
        .stage()
        .pane_chrome_nodes(&left)
        .expect("left chrome");
    {
        let win = h.headless.window(h.win).expect("win");
        assert!(
            !win.layout_style(left_nodes.drag_handle)
                .expect("ls")
                .is_display_none()
        );
        let handle_rect = win
            .node_geometry(left_nodes.drag_handle)
            .expect("h")
            .world_rect;
        let header_slot_rect = win
            .node_geometry(left_nodes.header_slot)
            .expect("h")
            .world_rect;
        assert!(
            handle_rect.origin.x.value() + handle_rect.size.width.value()
                <= header_slot_rect.origin.x.value() + 0.5
        );
        assert_eq!(
            win.image_content(left_nodes.drag_icon)
                .expect("icon")
                .resource_id,
            IconName::DotsSixVertical.resource_id()
        );
    }

    let handle_pt = h.pane_drag_point(&left);
    let hover_handle = h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: handle_pt,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(hover_handle.cursor, Cursor::Grab);

    let down_handle = h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: handle_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(down_handle.cursor, Cursor::Grabbing);
    h.tick_and_render(16.0);

    let small_move = h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(handle_pt.x.value() + 2.0),
                px(handle_pt.y.value() + 1.0),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(small_move.cursor, Cursor::Grabbing);
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::Pending
    );

    let up_same = h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: handle_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(up_same.cursor, Cursor::Grab);
    h.tick_and_render(16.0);
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::Idle
    );

    let _ = h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: handle_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: handle_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.tick_and_render(16.0);
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::Idle
    );

    let title_mid = {
        let win = h.headless.window(h.win).expect("win");
        let r = win
            .node_geometry(left_nodes.header_slot)
            .expect("slot")
            .world_rect;
        LogicalPoint::new(
            px(r.origin.x.value() + r.size.width.value() * 0.5),
            px(r.origin.y.value() + r.size.height.value() * 0.5),
        )
    };
    let hover_title = h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: title_mid,
            modifiers: Modifiers::empty(),
        },
    );
    assert_ne!(hover_title.cursor, Cursor::Grab);
    h.pointer_down(title_mid);
    h.pointer_move(LogicalPoint::new(
        px(title_mid.x.value() + 140.0),
        px(title_mid.y.value() + 80.0),
    ));
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::Idle
    );
    h.pointer_up(LogicalPoint::new(
        px(title_mid.x.value() + 140.0),
        px(title_mid.y.value() + 80.0),
    ));

    let tab_layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::HALF,
        head: Box::new(WorkspaceLayout::Pane {
            pane: tabbed_pane_spec(
                "p-tab",
                vec![
                    InstrumentTabEntry {
                        id: TabId::new_static("t1"),
                        selection: Some(make_selection('a')),
                        pinned: true,
                        config: DefaultTabConfig,
                    },
                    InstrumentTabEntry {
                        id: TabId::new_static("t2"),
                        selection: Some(make_selection('b')),
                        pinned: true,
                        config: DefaultTabConfig,
                    },
                ],
                0,
            ),
        }),
        tail: Box::new(WorkspaceLayout::Pane {
            pane: pane_spec_with("p-other", "test.blue_block"),
        }),
    };
    let mut th = DragHarness::build(tab_layout);
    let tab_pane = PaneId::new_static("p-tab");
    let tab_nodes = th
        .manager
        .stage()
        .pane_chrome_nodes(&tab_pane)
        .expect("tab chrome");
    let tab_empty_pt = {
        let win = th.headless.window(th.win).expect("win");
        let strip = th
            .manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&tab_pane)
            .expect("w")
            .tab_strip();
        assert_eq!(win.children(strip.tabs_row()).len(), 2);
        let r = win
            .node_geometry(tab_nodes.header_slot)
            .expect("slot")
            .world_rect;
        LogicalPoint::new(
            px(r.origin.x.value() + r.size.width.value() - 12.0),
            px(r.origin.y.value() + r.size.height.value() * 0.5),
        )
    };
    let hover_tab_empty = th.headless.inject_input(
        th.win,
        InputKind::PointerMove {
            position: tab_empty_pt,
            modifiers: Modifiers::empty(),
        },
    );
    assert_ne!(hover_tab_empty.cursor, Cursor::Grab);
    th.pointer_down(tab_empty_pt);
    th.pointer_move(LogicalPoint::new(
        px(tab_empty_pt.x.value() + 120.0),
        px(tab_empty_pt.y.value() + 80.0),
    ));
    assert_eq!(
        th.manager
            .drag_state(th.headless.window(th.win).expect("win"))
            .phase,
        PaneDragPhase::Idle
    );
    th.pointer_up(LogicalPoint::new(
        px(tab_empty_pt.x.value() + 120.0),
        px(tab_empty_pt.y.value() + 80.0),
    ));

    let tab_handle_pt = th.pane_drag_point(&tab_pane);
    th.pointer_down(tab_handle_pt);
    th.pointer_move(LogicalPoint::new(
        px(tab_handle_pt.x.value() + 120.0),
        px(tab_handle_pt.y.value() + 80.0),
    ));
    assert_eq!(
        th.manager
            .drag_state(th.headless.window(th.win).expect("win"))
            .phase,
        PaneDragPhase::DraggingPane
    );
    th.pointer_up(LogicalPoint::new(
        px(tab_handle_pt.x.value() + 120.0),
        px(tab_handle_pt.y.value() + 80.0),
    ));
}

#[test]
fn add_tab_button_appends_blank_tab_and_dragging_tab_label_splits_pane() {
    let layout = WorkspaceLayout::Pane {
        pane: tabbed_pane_spec(
            "p-tab",
            vec![InstrumentTabEntry {
                id: TabId::new_static("t1"),
                selection: Some(make_selection('a')),
                pinned: true,
                config: DefaultTabConfig,
            }],
            0,
        ),
    };
    let mut h = DragHarness::build(layout);
    let pane_id = PaneId::new_static("p-tab");

    let add_pt = {
        let strip = h
            .manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&pane_id)
            .expect("w")
            .tab_strip();
        let win = h.headless.window(h.win).expect("win");
        win.node_geometry(strip.add_button_node())
            .expect("add btn geom")
            .world_rect
            .center()
    };
    h.pointer_down(add_pt);
    h.pointer_up(add_pt);
    h.tick_and_render(16.0);

    let tab1_center = {
        let strip = h
            .manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&pane_id)
            .expect("w")
            .tab_strip();
        let win = h.headless.window(h.win).expect("win");
        assert_eq!(win.children(strip.tabs_row()).len(), 2);
        win.node_geometry(strip.tab_node_at(0).expect("t0"))
            .expect("tab1 pill geom")
            .world_rect
            .center()
    };

    let active_tab_index = |h: &mut DragHarness| -> usize {
        h.manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&pane_id)
            .expect("w")
            .tabs()
            .active_tab_index()
    };
    assert_eq!(active_tab_index(&mut h), 1);

    let picker_calls = Arc::new(AtomicUsize::new(0));
    let pc = Arc::clone(&picker_calls);
    h.host.set_instrument_picker(move |_, _| {
        pc.fetch_add(1, Ordering::SeqCst);
        widget::services::PickerHandle::new(|| {})
    });

    h.pointer_down(tab1_center);
    h.tick_and_render(16.0);
    h.pointer_up(tab1_center);
    h.tick_and_render(16.0);
    assert_eq!(
        active_tab_index(&mut h),
        0,
        "single-clicking previous tab must switch back to it"
    );

    h.pointer_down(tab1_center);
    h.pointer_up(tab1_center);
    h.pointer_down(tab1_center);
    h.pointer_up(tab1_center);
    h.tick_and_render(16.0);
    assert_eq!(
        picker_calls.load(Ordering::SeqCst),
        0,
        "double-clicking a tab must not open the instrument picker"
    );

    let tab2_center = {
        let strip = h
            .manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&pane_id)
            .expect("w")
            .tab_strip();
        let win = h.headless.window(h.win).expect("win");
        win.node_geometry(strip.tab_node_at(1).expect("t1"))
            .expect("tab2 pill geom")
            .world_rect
            .center()
    };

    h.pointer_down(tab2_center);
    h.tick_and_render(16.0);
    h.pointer_up(tab2_center);
    h.tick_and_render(16.0);
    assert_eq!(
        active_tab_index(&mut h),
        1,
        "single-clicking second tab must switch to it"
    );

    let tab2_label_center = {
        let strip = h
            .manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&pane_id)
            .expect("w")
            .tab_strip();
        let win = h.headless.window(h.win).expect("win");
        let tab2_rect = win
            .node_geometry(strip.tab_node_at(1).expect("t1"))
            .expect("tab2 rect")
            .world_rect;
        LogicalPoint::new(px(tab2_rect.origin.x.value() + 18.0), tab2_rect.center().y)
    };

    let pane_rect = h.pane_rect(&pane_id);
    let drop_target = LogicalPoint::new(
        px(pane_rect.origin.x.value() + pane_rect.size.width.value() * 0.9),
        px(pane_rect.origin.y.value() + pane_rect.size.height.value() * 0.5),
    );
    h.pointer_down(tab2_label_center);
    h.pointer_move(LogicalPoint::new(
        px(tab2_label_center.x.value() + 40.0),
        px(tab2_label_center.y.value() + 50.0),
    ));
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::DraggingTab
    );
    h.pointer_move(drop_target);
    h.pointer_up(drop_target);
    for _ in 0..30 {
        h.step_frame(16.6);
    }
    assert_eq!(h.manager.stage().pane_count(), 2);
}

#[test]
fn coins_button_blocks_tab_drag_and_floating_capsule_shows_venue_icon() {
    let layout = WorkspaceLayout::Pane {
        pane: tabbed_pane_spec(
            "p-coins-drag",
            vec![
                InstrumentTabEntry {
                    id: TabId::new_static("t1"),
                    selection: Some(make_selection('a')),
                    pinned: true,
                    config: DefaultTabConfig,
                },
                InstrumentTabEntry {
                    id: TabId::new_static("t2"),
                    selection: Some(make_selection('b')),
                    pinned: true,
                    config: DefaultTabConfig,
                },
            ],
            0,
        ),
    };
    let mut h = DragHarness::build(layout);
    let pane_id = PaneId::new_static("p-coins-drag");

    let (coins_center, label_pt) = {
        let strip = h
            .manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&pane_id)
            .expect("w")
            .tab_strip();
        let win = h.headless.window(h.win).expect("win");
        let tab1_pill = strip.tab_node_at(0).expect("t0");
        let mut stack = vec![tab1_pill];
        let mut coins_btn = None;
        while let Some(node) = stack.pop() {
            if let Some(img) = win.image_content(node)
                && img.resource_id == IconName::Coins.resource_id()
            {
                coins_btn = win.parent(node);
                break;
            }
            for &ch in win.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        let coins_node = coins_btn.expect("active tab coins button");
        let coins_pt = win
            .node_geometry(coins_node)
            .expect("coins geom")
            .world_rect
            .center();
        let tab1_rect = win.node_geometry(tab1_pill).expect("tab1 geom").world_rect;
        let lbl_pt = LogicalPoint::new(px(tab1_rect.origin.x.value() + 28.0), tab1_rect.center().y);
        (coins_pt, lbl_pt)
    };

    h.pointer_down(coins_center);
    h.pointer_move(LogicalPoint::new(
        px(coins_center.x.value() + 40.0),
        px(coins_center.y.value() + 50.0),
    ));
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::Idle,
        "dragging from coins button must not start tab drag"
    );
    h.pointer_up(coins_center);
    h.tick_and_render(16.0);

    h.pointer_down(label_pt);
    h.pointer_move(LogicalPoint::new(
        px(label_pt.x.value() + 40.0),
        px(label_pt.y.value() + 50.0),
    ));
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::DraggingTab
    );
    {
        let win = h.headless.window(h.win).expect("win");
        let host_node = h.manager.stage().floating_tab_host_node();
        let mut stack = vec![host_node];
        let mut saw_brand = false;
        while let Some(node) = stack.pop() {
            if let Some(img) = win.image_content(node)
                && img.resource_id == IconName::BrandBinance.resource_id()
            {
                saw_brand = true;
                break;
            }
            for &ch in win.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        assert!(
            saw_brand,
            "floating dragged tab capsule must include venue brand icon"
        );
    }
    h.pointer_up(label_pt);
    h.tick_and_render(16.0);
}

#[test]
fn pointer_single_tab_drag_guards_edges_incompatible_and_rejected_targets_then_merges_to_empty() {
    let layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::new(0.35).expect("r1"),
        head: Box::new(WorkspaceLayout::Pane {
            pane: tabbed_pane_spec(
                "p-src",
                vec![InstrumentTabEntry {
                    id: TabId::new_static("t-only"),
                    selection: Some(make_selection('a')),
                    pinned: true,
                    config: DefaultTabConfig,
                }],
                0,
            ),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Horizontal,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-incompat", "test.blue_block"),
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: tabbed_pane_spec(
                    "p-dst",
                    vec![InstrumentTabEntry {
                        id: TabId::new_static("t-dst"),
                        selection: Some(make_selection('b')),
                        pinned: true,
                        config: DefaultTabConfig,
                    }],
                    0,
                ),
            }),
        }),
    };
    let mut h = DragHarness::build(layout);
    let src = PaneId::new_static("p-src");
    let incompat = PaneId::new_static("p-incompat");
    let dst = PaneId::new_static("p-dst");
    let outer_split = h.manager.stage().tree().split_ids()[0];
    let outer_ratio_before = h.manager.stage().tree().ratio(outer_split);

    let tab_pt = {
        let strip = h
            .manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&src)
            .expect("src")
            .tab_strip();
        let win = h.headless.window(h.win).expect("win");
        let r = win
            .node_geometry(strip.tab_node_at(0).expect("t0"))
            .expect("r")
            .world_rect;
        LogicalPoint::new(px(r.origin.x.value() + 20.0), r.center().y)
    };

    h.manager
        .stage_mut()
        .pane_widget_mut::<MockTabbedWidget>(&dst)
        .expect("dst")
        .set_reject_merge(true);

    let incompat_rect = h.pane_rect(&incompat);
    let dst_rect = h.pane_rect(&dst);
    let src_rect = h.pane_rect(&src);

    h.pointer_down(tab_pt);
    h.pointer_move(LogicalPoint::new(
        px(tab_pt.x.value()),
        px(tab_pt.y.value() + 50.0),
    ));
    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::DraggingTab
    );

    for probe_pt in [
        LogicalPoint::new(px(src_rect.origin.x.value() + 20.0), src_rect.center().y),
        LogicalPoint::new(
            px(src_rect.origin.x.value() + src_rect.size.width.value() - 20.0),
            src_rect.center().y,
        ),
        incompat_rect.center(),
        dst_rect.center(),
    ] {
        h.pointer_move(probe_pt);
        let snap = h.manager.drag_state(h.headless.window(h.win).expect("win"));
        assert_eq!(
            snap.preview_zone, None,
            "single-tab drag must not offer split/incompatible/rejected drop zone at {probe_pt:?}"
        );
    }

    h.pointer_up(dst_rect.center());
    h.pump_until_settled(30);
    assert_eq!(
        h.manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&src)
            .expect("src still intact")
            .tabs()
            .tab_count(),
        1
    );
    assert_eq!(
        h.manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&dst)
            .expect("dst still intact")
            .tabs()
            .tab_count(),
        1
    );

    h.manager
        .stage_mut()
        .pane_widget_mut::<MockTabbedWidget>(&dst)
        .expect("dst")
        .set_reject_merge(false);

    h.pointer_down(tab_pt);
    h.pointer_move(LogicalPoint::new(
        px(tab_pt.x.value()),
        px(tab_pt.y.value() + 50.0),
    ));
    h.pointer_move(dst_rect.center());
    let snap = h.manager.drag_state(h.headless.window(h.win).expect("win"));
    assert_eq!(snap.preview_pane.as_ref(), Some(&dst));
    assert_eq!(snap.preview_zone, Some(DockZone::MergeTab));
    h.pointer_up(dst_rect.center());
    h.pump_until_settled(35);

    assert_eq!(h.manager.stage().pane_count(), 3);
    assert_eq!(
        h.manager.stage().tree().ratio(outer_split),
        outer_ratio_before
    );
    assert!(
        h.manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&src)
            .is_none()
    );
    let dst_w = h
        .manager
        .stage()
        .pane_widget_ref::<MockTabbedWidget>(&dst)
        .expect("dst");
    assert_eq!(dst_w.tabs().tab_count(), 2);
    assert_eq!(dst_w.tabs().tabs()[1].selection, Some(make_selection('a')));
}

#[test]
fn split_pane_two_phase_squeeze_then_fade_scale_and_bare_canvas_gpu_readback() {
    let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: pane_spec_with("p-root", "test.red_block"),
    });
    let root = PaneId::new_static("p-root");
    let before_rect = h.pane_rect(&root);
    assert!((before_rect.size.width.value() - 1200.0).abs() <= 1.0);

    let new_pane = h
        .split(&root, SplitOrientation::Horizontal, SplitPlacement::After)
        .expect("split right");
    let new_node = h
        .manager
        .stage()
        .pane_container(&new_pane)
        .expect("new node");
    let hidden_park = h.manager.stage().hidden_park_node();

    assert_eq!(h.manager.stage().pane_count(), 2);
    assert_eq!(
        h.headless.window(h.win).expect("win").parent(new_node),
        Some(hidden_park)
    );
    let snap0 = h.manager.lifecycle_state();
    assert!(snap0.is_animating);
    assert!(matches!(
        snap0.entering_panes.as_slice(),
        [(id, PaneEnterPhase::WaitingForSpace { .. })] if id == &new_pane
    ));
    assert_eq!(snap0.active_splits.len(), 1);
    assert_eq!(snap0.active_splits[0].1, SplitAnimKind::Expanding);

    let mut prev_root_w = before_rect.size.width.value();
    let mut saw_phase1_empty_canvas = false;
    let mut saw_phase2_fade_scale = false;
    let mut prev_op = 0.0f32;
    let mut prev_scale = PANE_ENTER_SCALE_FROM;

    for _ in 0..45 {
        h.step_frame(16.6);
        let snap = h.manager.lifecycle_state();
        let cur_root_w = h.pane_rect(&root).size.width.value();
        assert!(
            cur_root_w <= prev_root_w + 0.5,
            "root width must monotonically shrink during split expand: prev={prev_root_w}, cur={cur_root_w}"
        );
        assert!(
            cur_root_w >= 596.0,
            "root width must not overshoot target ~598px: got {cur_root_w}"
        );
        prev_root_w = cur_root_w;

        if let Some((_, PaneEnterPhase::WaitingForSpace { .. })) = snap.entering_panes.first() {
            assert_eq!(
                h.headless.window(h.win).expect("win").parent(new_node),
                Some(hidden_park)
            );
            if cur_root_w < 960.0 && !saw_phase1_empty_canvas {
                let img = h.headless.readback(h.win).expect("phase1 readback");
                let empty_px = img.pixel_at(1120, 400);
                assert!(
                    empty_px[0] < 60 && empty_px[1] < 60 && empty_px[2] < 70,
                    "phase 1 empty slot must expose bare dark canvas, got {:?}",
                    empty_px
                );
                saw_phase1_empty_canvas = true;
            }
        } else if let Some((_, PaneEnterPhase::FadingIn)) = snap.entering_panes.first() {
            let win = h.headless.window(h.win).expect("win");
            assert_ne!(win.parent(new_node), Some(hidden_park));
            assert_eq!(
                win.visual_style(new_node).expect("vis").backdrop_blur.0,
                0.0
            );
            let m = win.node_motion(new_node);
            let op = m.opacity.unwrap_or(0.0);
            assert!(op >= prev_op - 1e-4 && op <= 1.001);
            assert!((m.scale.x - m.scale.y).abs() <= 1e-4);
            assert!(m.scale.x >= prev_scale - 1e-4 && m.scale.x <= 1.001);
            if op > 0.15 && op < 0.90 && m.scale.x < 0.99 {
                saw_phase2_fade_scale = true;
            }
            prev_op = op;
            prev_scale = m.scale.x;
        }
        if !h
            .manager
            .is_animating(h.headless.window(h.win).expect("win"))
        {
            break;
        }
    }

    assert!(
        saw_phase1_empty_canvas,
        "expected Phase 1 bare canvas squeeze"
    );
    assert!(saw_phase2_fade_scale, "expected Phase 2 fade+scale");

    h.step_frame(16.6);
    let win = h.headless.window(h.win).expect("win");
    assert!(!h.manager.is_animating(win));
    assert!(h.manager.lifecycle_state().entering_panes.is_empty());
    assert!(h.manager.lifecycle_state().active_splits.is_empty());
    assert_eq!(
        win.visual_style(new_node).expect("vis").backdrop_blur.0,
        PANEL_BACKDROP_BLUR_PX
    );
    let settled_motion = win.node_motion(new_node);
    assert!(settled_motion.is_effective_identity());
    assert!((h.pane_rect(&root).size.width.value() - 598.0).abs() <= 1.5);
    assert!((h.pane_rect(&new_pane).size.width.value() - 598.0).abs() <= 1.5);

    let top_pane = h
        .split(
            &new_pane,
            SplitOrientation::Vertical,
            SplitPlacement::Before,
        )
        .expect("split top");
    h.pump_until_settled(45);
    let r_top = h.pane_rect(&top_pane);
    let r_bottom = h.pane_rect(&new_pane);
    assert!(r_top.origin.y.value() + r_top.size.height.value() < r_bottom.origin.y.value());
    assert!((r_top.size.height.value() - 398.0).abs() <= 1.5);
    assert!((r_bottom.size.height.value() - 398.0).abs() <= 1.5);
}

#[test]
fn close_pane_two_phase_fade_scale_then_unmount_then_squeeze_gpu_readback() {
    let mut h = LifecycleHarness::build(two_pane_layout(0.5));
    let left = PaneId::new_static("p-left");
    let right = PaneId::new_static("p-right");
    let left_w_before = h.pane_rect(&left).size.width.value();
    let right_node = h
        .manager
        .stage()
        .pane_container(&right)
        .expect("right node");

    assert!(h.close(&right));

    assert_eq!(h.manager.stage().pane_count(), 1);
    assert_eq!(h.manager.stage().pane_ids(), vec![left.clone()]);
    assert!(matches!(
        h.manager.stage().snapshot_layout(),
        WorkspaceLayout::Pane { ref pane } if pane.id == left
    ));
    assert!(!h.close(&left), "last surviving pane must not be closable");
    let left_nodes = h
        .manager
        .stage()
        .pane_chrome_nodes(&left)
        .expect("left chrome");
    assert!(
        h.headless
            .window(h.win)
            .expect("win")
            .layout_style(left_nodes.close_button)
            .expect("ls")
            .is_display_none()
    );
    assert!(
        h.headless
            .window(h.win)
            .expect("win")
            .layout_style(left_nodes.drag_handle)
            .expect("drag ls")
            .is_display_none()
    );
    assert_eq!(h.unmount_count(), 0);
    assert_eq!(
        h.manager.stage().closing_pane_container(&right),
        Some(right_node)
    );

    let mut saw_phase1_fade_scale = false;
    let mut saw_unmount_before_squeeze_done = false;
    let mut saw_phase2_squeeze = false;
    let mut prev_left_w = left_w_before;
    let mut prev_op = 1.0f32;
    let mut prev_scale = 1.0f32;

    for _ in 0..50 {
        h.step_frame(16.6);
        let snap = h.manager.lifecycle_state();
        let cur_left_w = h.pane_rect(&left).size.width.value();

        if let Some((_, PaneClosePhase::FadingOut)) = snap.closing_panes.first() {
            assert_eq!(h.unmount_count(), 0);
            assert!(
                (cur_left_w - left_w_before).abs() <= 1.0,
                "adjacent pane must wait for close fade-out before squeezing"
            );
            let win = h.headless.window(h.win).expect("win");
            assert_eq!(
                win.visual_style(right_node).expect("vis").backdrop_blur.0,
                0.0
            );
            let m = win.node_motion(right_node);
            let op = m.opacity.unwrap_or(1.0);
            assert!(op <= prev_op + 1e-4 && op >= -1e-4);
            assert!((m.scale.x - m.scale.y).abs() <= 1e-4);
            assert!(m.scale.x <= prev_scale + 1e-4 && m.scale.x >= PANE_EXIT_SCALE_TO - 1e-4);
            if op > 0.15 && op < 0.85 && !saw_phase1_fade_scale {
                let img = h.headless.readback(h.win).expect("close phase1 readback");
                let center_px = img.pixel_at(900, 400);
                let margin_px = img.pixel_at(605, 400);
                assert!(
                    center_px[2] > margin_px[2] + 15,
                    "shrinking blue pane center {:?} must be brighter than scaled margin {:?}",
                    center_px,
                    margin_px
                );
                saw_phase1_fade_scale = true;
            }
            prev_op = op;
            prev_scale = m.scale.x;
        } else if !snap.active_splits.is_empty() {
            assert_eq!(h.unmount_count(), 1);
            assert_eq!(h.manager.stage().closing_pane_container(&right), None);
            if cur_left_w < 1160.0 {
                saw_unmount_before_squeeze_done = true;
            }
            assert!(
                cur_left_w >= prev_left_w - 0.5,
                "left pane must expand monotonically during phase 2"
            );
            if cur_left_w > left_w_before + 30.0 && cur_left_w < 1180.0 {
                saw_phase2_squeeze = true;
            }
        }
        prev_left_w = cur_left_w;
        if !h
            .manager
            .is_animating(h.headless.window(h.win).expect("win"))
        {
            break;
        }
    }

    assert!(saw_phase1_fade_scale);
    assert!(saw_unmount_before_squeeze_done);
    assert!(saw_phase2_squeeze);
    assert_eq!(h.unmount_count(), 1);
    assert!((h.pane_rect(&left).size.width.value() - 1200.0).abs() <= 1.0);
    assert!(h.manager.stage().tree().split_ids().is_empty());
    assert!(!h.manager.lifecycle_state().is_animating);
}

#[test]
fn tab_drag_out_uses_unified_squeeze_then_fade_scale_lifecycle() {
    let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: PaneSpec::empty(),
    });
    let pane_a = h.manager.stage().pane_ids()[0].clone();
    let tabbed_id = WidgetId::new_static("test.tabbed_drag");
    let second_tab: TabId = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(h.manager.set_pane_widget(
            &pane_a,
            &tabbed_id,
            window,
            reactive,
            &h.registry,
            &h.host
        ));
        let first = h
            .manager
            .stage()
            .pane_widget_ref::<MockTabbedWidget>(&pane_a)
            .expect("w")
            .tabs()
            .tab_ids()[0]
            .clone();
        assert_eq!(
            h.manager.stage_mut().with_pane_widget(
                &pane_a,
                window,
                reactive,
                &h.host,
                |any, ctx| {
                    any.downcast_mut::<MockTabbedWidget>()
                        .expect("w")
                        .replace_tab_selection(&first, make_selection('a'), ctx)
                },
            ),
            Some(true)
        );
        h.manager
            .stage_mut()
            .with_pane_widget(&pane_a, window, reactive, &h.host, |any, ctx| {
                any.downcast_mut::<MockTabbedWidget>().expect("w").add_tab(
                    Some(make_selection('b')),
                    true,
                    ctx,
                )
            })
            .expect("tab b")
    };
    h.step_frame(16.0);

    let start = LogicalPoint::new(px(120.0), px(14.0));
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager.stage_mut().begin_pane_drag(
            DragOrigin::Detach {
                source_pane: pane_a.clone(),
                token: SmolStr::new(second_tab.as_str()),
                preview: DetachPreview {
                    label: SmolStr::new_static("Tab B"),
                    leading_icon: None,
                    accented: false,
                    show_dot: false,
                },
                allow_split: true,
            },
            start,
            window,
            reactive,
            &h.host,
        );
    }
    let drop_pt = LogicalPoint::new(px(1120.0), px(400.0));
    h.pointer_move(drop_pt);
    h.pump_until_settled(20);
    h.pointer_up(drop_pt);

    assert_eq!(
        h.manager
            .drag_state(h.headless.window(h.win).expect("win"))
            .phase,
        PaneDragPhase::SettlingTabSplit
    );
    let snap = h.manager.lifecycle_state();
    assert_eq!(snap.entering_panes.len(), 1);
    let new_pane = snap.entering_panes[0].0.clone();
    assert!(matches!(
        snap.entering_panes[0].1,
        PaneEnterPhase::WaitingForSpace { .. }
    ));

    let mut saw_fading_in = false;
    for _ in 0..45 {
        h.step_frame(16.6);
        if h.manager
            .lifecycle_state()
            .entering_panes
            .iter()
            .any(|(id, p)| id == &new_pane && *p == PaneEnterPhase::FadingIn)
        {
            saw_fading_in = true;
        }
        if !h
            .manager
            .is_animating(h.headless.window(h.win).expect("win"))
        {
            break;
        }
    }
    assert!(saw_fading_in);
    assert_eq!(h.manager.stage().pane_count(), 2);
    assert!((h.pane_rect(&new_pane).size.width.value() - 598.0).abs() <= 1.5);
}

#[test]
fn close_phase1_runs_strictly_on_motion_only_fast_path() {
    let mut h = LifecycleHarness::build(three_pane_nested_right_layout());
    let pane_c = PaneId::new_static("p-c");
    assert!(h.close(&pane_c));

    let _setup_frame = h.tick_and_render(0.0);

    let mut motion_only_frames = 0usize;
    for _ in 0..6 {
        let out = h.tick_and_render(16.6);
        let snap = h.manager.lifecycle_state();
        if snap
            .closing_panes
            .iter()
            .any(|(id, p)| id == &pane_c && *p == PaneClosePhase::FadingOut)
        {
            assert!(out.did_render);
            assert!(
                out.motion_only_update,
                "close phase 1 must run strictly on GPU motion-only fast path"
            );
            assert!(!out.did_layout);
            assert!(!out.did_paint);
            assert!(!out.did_cascade);
            motion_only_frames += 1;
        }
    }
    assert!(motion_only_frames >= 5);
    h.pump_until_settled(40);
}

#[test]
fn add_phase2_tail_runs_strictly_on_motion_only_fast_path() {
    let mut h = LifecycleHarness::build_with_size(
        WorkspaceLayout::Pane {
            pane: pane_spec_with("p-root", "test.red_block"),
        },
        LogicalSize::new(px(460.0), px(400.0)),
    );
    let root = PaneId::new_static("p-root");
    let new_pane = h
        .split(&root, SplitOrientation::Horizontal, SplitPlacement::After)
        .expect("split");

    let mut phase2_motion_only = 0usize;
    let mut saw_split_settled_while_fading = false;
    for _ in 0..160 {
        let out = h.tick_and_render(4.16);
        let snap = h.manager.lifecycle_state();
        let fading = snap
            .entering_panes
            .iter()
            .any(|(id, p)| id == &new_pane && *p == PaneEnterPhase::FadingIn);
        if fading && snap.active_splits.is_empty() {
            if saw_split_settled_while_fading {
                assert!(out.motion_only_update);
                assert!(!out.did_layout);
                assert!(!out.did_paint);
                phase2_motion_only += 1;
            }
            saw_split_settled_while_fading = true;
        } else if fading && out.motion_only_update {
            assert!(!out.did_layout);
            assert!(!out.did_paint);
            phase2_motion_only += 1;
        }
        if !h
            .manager
            .is_animating(h.headless.window(h.win).expect("win"))
        {
            break;
        }
    }
    assert!(
        phase2_motion_only >= 6,
        "expected >=6 motion-only frames during add phase 2 (got {phase2_motion_only})"
    );
}

#[test]
fn incremental_split_dom_and_local_boundary_preserve_unaffected_siblings() {
    let mut h = LifecycleHarness::build(six_pane_layout());
    let l2 = PaneId::new_static("p-l2");
    let r2 = PaneId::new_static("p-r2");
    let r3 = PaneId::new_static("p-r3");

    let left_inner_split = h
        .manager
        .stage()
        .tree()
        .parent_split_of(&l2)
        .expect("l2 split")
        .split_id;
    let right_inner_split = h
        .manager
        .stage()
        .tree()
        .parent_split_of(&r2)
        .expect("r2 split")
        .split_id;
    let left_sash_before = h
        .manager
        .stage()
        .sash_node(left_inner_split)
        .expect("left sash");
    let right_sash_before = h
        .manager
        .stage()
        .sash_node(right_inner_split)
        .expect("right sash");

    let r4 = h
        .split(&r3, SplitOrientation::Vertical, SplitPlacement::After)
        .expect("split r3");
    assert_eq!(
        h.manager.stage().sash_node(left_inner_split),
        Some(left_sash_before),
        "incremental split must never recreate unaffected sibling splits"
    );
    assert_eq!(
        h.manager.stage().sash_node(right_inner_split),
        Some(right_sash_before)
    );

    let _init = h.tick_and_render(16.0);
    let mut local_boundary_frames = 0usize;
    for _ in 0..10 {
        let out = h.tick_and_render(16.6);
        if out.did_layout {
            assert_eq!(
                out.layout_report.roots_computed, 1,
                "SplitFlexAnim inside local boundary must compute only 1 sub-root"
            );
            assert!(
                out.layout_report.nodes_snapped <= 60,
                "local boundary must not re-snap all 6 panes (got {})",
                out.layout_report.nodes_snapped
            );
            local_boundary_frames += 1;
        }
    }
    assert!(local_boundary_frames >= 3);
    h.pump_until_settled(40);

    assert!(h.close(&r4));
    h.pump_until_settled(45);
    assert_eq!(
        h.manager.stage().sash_node(left_inner_split),
        Some(left_sash_before),
        "incremental collapse must never recreate unaffected sibling splits"
    );
    assert_eq!(
        h.manager.stage().sash_node(right_inner_split),
        Some(right_sash_before)
    );
}

#[test]
fn split_flex_pixel_deadband_suppresses_subpixel_churn_at_240hz() {
    let mut h = LifecycleHarness::build(two_pane_layout(0.5));
    let right = PaneId::new_static("p-right");
    let left = PaneId::new_static("p-left");
    assert!(h.close(&right));

    for _ in 0..10 {
        h.step_frame(16.0);
        if !h.manager.lifecycle_state().active_splits.is_empty() {
            break;
        }
    }
    assert!(!h.manager.lifecycle_state().active_splits.is_empty());

    let mut total_240hz_frames = 0usize;
    let mut layout_frames = 0usize;
    let mut skipped_frames = 0usize;
    for _ in 0..120 {
        let out = h.tick_and_render(4.16);
        total_240hz_frames += 1;
        if out.did_layout {
            layout_frames += 1;
        } else if out.idle {
            skipped_frames += 1;
        }
        if !h
            .manager
            .is_animating(h.headless.window(h.win).expect("win"))
        {
            break;
        }
    }

    let elapsed_ms = total_240hz_frames as f64 * 4.16;
    assert!(
        elapsed_ms <= 420.0,
        "pixel-settled cutoff must complete within 420ms (took {elapsed_ms:.1}ms)"
    );
    assert!(
        skipped_frames >= 10,
        "240Hz sub-half-pixel frames must be skipped by deadband (layout={layout_frames}, skipped={skipped_frames})"
    );
    assert!((h.pane_rect(&left).size.width.value() - 1200.0).abs() <= 1.0);
}

#[test]
fn concurrent_independent_and_nested_closes() {
    let mut h4 = LifecycleHarness::build(four_pane_grid_layout());
    let a = PaneId::new_static("p-a");
    let b = PaneId::new_static("p-b");
    let c = PaneId::new_static("p-c");
    let d = PaneId::new_static("p-d");
    assert!(h4.close(&b));
    h4.step_frame(16.6);
    h4.step_frame(16.6);
    assert!(h4.close(&d));
    assert_eq!(h4.manager.stage().pane_count(), 2);
    assert_eq!(h4.manager.lifecycle_state().closing_panes.len(), 2);
    h4.pump_until_settled(50);
    assert_eq!(h4.unmount_count(), 2);
    assert_eq!(h4.manager.stage().pane_ids(), vec![a.clone(), c.clone()]);
    assert!((h4.pane_rect(&a).size.height.value() - 800.0).abs() <= 1.5);
    assert!((h4.pane_rect(&c).size.height.value() - 800.0).abs() <= 1.5);

    let mut h_nested = LifecycleHarness::build(three_pane_nested_right_layout());
    let c_height_before = h_nested.pane_rect(&c).size.height.value();
    assert!(h_nested.close(&b));
    h_nested.step_frame(16.6);
    h_nested.step_frame(16.6);
    h_nested.step_frame(16.6);
    assert!(h_nested.close(&c));
    assert_eq!(h_nested.manager.stage().pane_count(), 1);
    assert!(!h_nested.close(&a));

    for _ in 0..10 {
        h_nested.step_frame(16.6);
        if let Some(c_node) = h_nested.manager.stage().closing_pane_container(&c) {
            let ch = h_nested
                .headless
                .window(h_nested.win)
                .expect("win")
                .node_geometry(c_node)
                .expect("geom")
                .world_rect
                .size
                .height
                .value();
            assert!(
                (ch - c_height_before).abs() <= 2.0,
                "closing pane C must not expand into already-closing sibling B before fading out"
            );
        }
    }
    h_nested.pump_until_settled(50);
    assert_eq!(h_nested.unmount_count(), 2);
    assert!((h_nested.pane_rect(&a).size.width.value() - 1200.0).abs() <= 1.0);
    assert!(h_nested.manager.stage().tree().split_ids().is_empty());

    let mut h_mid = LifecycleHarness::build(three_pane_nested_right_layout());
    assert!(h_mid.close(&b));
    for _ in 0..12 {
        h_mid.step_frame(16.6);
        if !h_mid.manager.lifecycle_state().active_splits.is_empty() {
            break;
        }
    }
    h_mid.step_frame(16.6);
    h_mid.step_frame(16.6);
    assert!(h_mid.close(&c));
    let _setup = h_mid.tick_and_render(0.0);
    let fast = h_mid.tick_and_render(16.6);
    assert!(fast.motion_only_update);
    assert!(!fast.did_layout);
    h_mid.pump_until_settled(50);
    assert_eq!(h_mid.unmount_count(), 2);
    assert!((h_mid.pane_rect(&a).size.width.value() - 1200.0).abs() <= 1.0);
}

#[test]
fn close_pane_mid_enter_phase1_and_phase2() {
    let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: pane_spec_with("p-root", "test.red_block"),
    });
    let root = PaneId::new_static("p-root");
    let p1 = h
        .split(&root, SplitOrientation::Horizontal, SplitPlacement::After)
        .expect("split 1");
    h.step_frame(16.6);
    h.step_frame(16.6);
    assert!(matches!(
        h.manager.lifecycle_state().entering_panes.as_slice(),
        [(id, PaneEnterPhase::WaitingForSpace { .. })] if id == &p1
    ));
    let w_at_close = h.pane_rect(&root).size.width.value();
    assert!(w_at_close < 1160.0);
    assert!(h.close(&p1));
    assert_eq!(h.manager.stage().pane_count(), 1);
    assert_eq!(h.manager.stage().closing_pane_container(&p1), None);
    let snap_retarget = h.manager.lifecycle_state();
    assert_eq!(snap_retarget.active_splits.len(), 1);
    assert_eq!(snap_retarget.active_splits[0].1, SplitAnimKind::Collapsing);
    h.pump_until_settled(45);
    assert!((h.pane_rect(&root).size.width.value() - 1200.0).abs() <= 1.0);

    let p2 = h
        .split(&root, SplitOrientation::Horizontal, SplitPlacement::After)
        .expect("split 2");
    let p2_node = h.manager.stage().pane_container(&p2).expect("p2 node");
    let mut mid_op = 0.0f32;
    for _ in 0..20 {
        h.step_frame(16.6);
        let snap = h.manager.lifecycle_state();
        if snap
            .entering_panes
            .iter()
            .any(|(id, p)| id == &p2 && *p == PaneEnterPhase::FadingIn)
        {
            let op = h
                .headless
                .window(h.win)
                .expect("win")
                .node_motion(p2_node)
                .opacity
                .unwrap_or(0.0);
            if (0.30..=0.85).contains(&op) {
                mid_op = op;
                break;
            }
        }
    }
    assert!((0.30..=0.85).contains(&mid_op));
    assert!(h.close(&p2));
    h.step_frame(16.6);
    let reversed_op = h
        .headless
        .window(h.win)
        .expect("win")
        .node_motion(p2_node)
        .opacity
        .unwrap_or(1.0);
    assert!(
        reversed_op <= mid_op + 0.02,
        "closing mid fade-in must reverse from current opacity ({mid_op}) without jumping to 1.0, got {reversed_op}"
    );
    h.pump_until_settled(50);
    assert!((h.pane_rect(&root).size.width.value() - 1200.0).abs() <= 1.0);
    assert!(h.manager.stage().tree().split_ids().is_empty());
}

#[test]
fn rapid_consecutive_splits_animate_concurrently() {
    let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: pane_spec_with("p-root", "test.red_block"),
    });
    let root = PaneId::new_static("p-root");
    let b = h
        .split(&root, SplitOrientation::Horizontal, SplitPlacement::After)
        .expect("split b");
    h.step_frame(16.6);
    h.step_frame(16.6);
    let c = h
        .split(&root, SplitOrientation::Vertical, SplitPlacement::After)
        .expect("split c");
    h.step_frame(16.6);
    let snap = h.manager.lifecycle_state();
    assert_eq!(snap.active_splits.len(), 2);
    assert_eq!(snap.entering_panes.len(), 2);

    h.pump_until_settled(50);
    assert_eq!(h.manager.stage().pane_count(), 3);
    assert!((h.pane_rect(&b).size.width.value() - 598.0).abs() <= 1.5);
    assert!((h.pane_rect(&root).size.width.value() - 598.0).abs() <= 1.5);
    assert!((h.pane_rect(&root).size.height.value() - 398.0).abs() <= 1.5);
    assert!((h.pane_rect(&c).size.height.value() - 398.0).abs() <= 1.5);
}

#[test]
fn maximized_pane_hides_drag_split_and_close_buttons_and_restores_properly() {
    let mut h = LifecycleHarness::build(two_pane_layout(0.5));
    let left = PaneId::new_static("p-left");

    let check_buttons = |h: &LifecycleHarness, pane: &PaneId| -> (bool, bool, bool) {
        let nodes = h.manager.stage().pane_chrome_nodes(pane).expect("chrome");
        let w = h.headless.window(h.win).expect("win");
        (
            !w.layout_style(nodes.drag_handle)
                .expect("drag")
                .is_display_none(),
            !w.layout_style(nodes.split_button)
                .expect("split")
                .is_display_none(),
            !w.layout_style(nodes.close_button)
                .expect("close")
                .is_display_none(),
        )
    };

    assert_eq!(check_buttons(&h, &left), (true, true, true));

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .stage_mut()
                .toggle_maximize(&left, window, reactive, &h.host)
        );
    }
    h.step_frame(16.0);
    assert_eq!(check_buttons(&h, &left), (false, false, false));

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager.refresh_theme_or_locale(window, reactive, &h.host);
    }
    h.step_frame(16.0);
    assert_eq!(check_buttons(&h, &left), (false, false, false));

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .stage_mut()
                .toggle_maximize(&left, window, reactive, &h.host)
        );
    }
    h.step_frame(16.0);
    assert_eq!(check_buttons(&h, &left), (true, true, true));

    let mut single = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: pane_spec_with("p-only", "test.red_block"),
    });
    let only = PaneId::new_static("p-only");
    assert_eq!(check_buttons(&single, &only), (false, true, false));
    {
        let (window, reactive) = single
            .headless
            .window_and_reactive_mut(single.win)
            .expect("win");
        assert!(
            single
                .manager
                .stage_mut()
                .toggle_maximize(&only, window, reactive, &single.host)
        );
    }
    single.step_frame(16.0);
    assert_eq!(check_buttons(&single, &only), (false, false, false));
    {
        let (window, reactive) = single
            .headless
            .window_and_reactive_mut(single.win)
            .expect("win");
        assert!(
            single
                .manager
                .stage_mut()
                .toggle_maximize(&only, window, reactive, &single.host)
        );
    }
    single.step_frame(16.0);
    assert_eq!(check_buttons(&single, &only), (false, true, false));
}

#[test]
fn pane_chrome_flat_order_stable_node_ids_and_non_active_maximize_icons() {
    let mut h = LifecycleHarness::build(two_pane_layout(0.5));
    let left = PaneId::new_static("p-left");
    let nodes = h.manager.stage().pane_chrome_nodes(&left).expect("nodes");

    {
        let win = h.headless.window(h.win).expect("win");
        let header_children = win.children(nodes.header_row);
        assert_eq!(header_children.len(), 2);
        let inner_row = header_children[0];
        let row_children = win.children(inner_row);
        assert_eq!(row_children.len(), 2);
        let header_left = row_children[0];
        assert_eq!(row_children[1], nodes.chrome_slot);
        assert_eq!(
            win.children(header_left),
            vec![nodes.drag_handle, nodes.follow_button, nodes.header_slot]
        );
        assert_eq!(
            win.children(nodes.chrome_slot),
            vec![
                nodes.select_widget_button,
                nodes.maximize_button,
                nodes.split_button,
                nodes.close_button,
            ]
        );
        assert_eq!(win.children(nodes.split_button)[0], nodes.split_icon);
        assert_eq!(
            win.image_content(nodes.drag_icon)
                .expect("drag")
                .resource_id,
            IconName::DotsSixVertical.resource_id()
        );
        assert_eq!(
            win.image_content(nodes.select_widget_icon)
                .expect("sel")
                .resource_id,
            IconName::CirclesThreePlus.resource_id()
        );
        assert_eq!(
            win.image_content(nodes.maximize_icon)
                .expect("max")
                .resource_id,
            IconName::CornersOut.resource_id()
        );
        assert_eq!(
            win.image_content(nodes.split_icon)
                .expect("split")
                .resource_id,
            IconName::SquareSplitHorizontal.resource_id()
        );
        assert_eq!(
            win.image_content(nodes.close_icon)
                .expect("close")
                .resource_id,
            IconName::Close.resource_id()
        );

        let theme = h.host.current_theme(h.headless.reactive());
        let max_vis = win.visual_style(nodes.maximize_button).expect("max vis");
        assert!(max_vis.background.is_transparent());
        assert_eq!(max_vis.border.width.0, 0.0);
        assert_eq!(
            win.image_content(nodes.maximize_icon).expect("max").tint,
            theme.palette.text_secondary
        );
    }

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .stage_mut()
                .toggle_maximize(&left, window, reactive, &h.host)
        );
    }
    h.step_frame(16.0);
    assert_eq!(h.manager.stage().pane_chrome_nodes(&left), Some(nodes));
    {
        let win = h.headless.window(h.win).expect("win");
        let theme = h.host.current_theme(h.headless.reactive());
        assert_eq!(
            win.image_content(nodes.maximize_icon)
                .expect("min")
                .resource_id,
            IconName::CornersIn.resource_id()
        );
        let max_vis = win.visual_style(nodes.maximize_button).expect("max vis");
        assert!(max_vis.background.is_transparent());
        assert_eq!(max_vis.border.width.0, 0.0);
        assert_eq!(
            win.image_content(nodes.maximize_icon).expect("min").tint,
            theme.palette.text_secondary
        );
    }

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.host.language.set_language(reactive, Locale::ZhCn);
        h.manager.refresh_theme_or_locale(window, reactive, &h.host);
    }
    h.step_frame(16.0);
    assert_eq!(h.manager.stage().pane_chrome_nodes(&left), Some(nodes));
    {
        let win = h.headless.window(h.win).expect("win");
        let theme = h.host.current_theme(h.headless.reactive());
        assert_eq!(
            win.image_content(nodes.maximize_icon)
                .expect("min")
                .resource_id,
            IconName::CornersIn.resource_id()
        );
        let max_vis = win.visual_style(nodes.maximize_button).expect("max vis");
        assert!(max_vis.background.is_transparent());
        assert_eq!(max_vis.border.width.0, 0.0);
        assert_eq!(
            win.image_content(nodes.maximize_icon).expect("min").tint,
            theme.palette.text_secondary
        );
    }

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .stage_mut()
                .toggle_maximize(&left, window, reactive, &h.host)
        );
    }
    h.step_frame(16.0);
    assert_eq!(h.manager.stage().pane_chrome_nodes(&left), Some(nodes));
    assert_eq!(
        h.headless
            .window(h.win)
            .expect("win")
            .image_content(nodes.maximize_icon)
            .expect("restored")
            .resource_id,
        IconName::CornersOut.resource_id()
    );
}

#[test]
fn empty_pane_header_slot_stays_empty_on_mount_and_refresh() {
    let only = PaneId::new_static("empty-only");
    let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: PaneSpec {
            id: only.clone(),
            content: PaneContentSpec::Empty,
            follow_group: None,
        },
    });
    let nodes = h.manager.stage().pane_chrome_nodes(&only).expect("nodes");
    assert!(
        h.headless
            .window(h.win)
            .expect("win")
            .children(nodes.header_slot)
            .is_empty()
    );

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.host.language.set_language(reactive, Locale::ZhCn);
        h.manager.refresh_theme_or_locale(window, reactive, &h.host);
    }
    h.step_frame(16.0);
    assert!(
        h.headless
            .window(h.win)
            .expect("win")
            .children(nodes.header_slot)
            .is_empty()
    );
}

#[test]
fn split_dropdown_all_four_directions_alignment_and_dismissal() {
    use ui::event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton};

    let click_at = |h: &mut LifecycleHarness, pt: LogicalPoint| {
        h.headless.inject_input(
            h.win,
            InputKind::PointerDown {
                position: pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        h.headless.inject_input(
            h.win,
            InputKind::PointerUp {
                position: pt,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        h.step_frame(16.0);
        h.step_frame(16.0);
    };

    let expected_items = [
        (
            IconName::ColumnsPlusRight,
            "横向拆分并停留在左侧",
            "Split horizontally, stay left",
        ),
        (
            IconName::ColumnsPlusLeft,
            "横向拆分并停留在右侧",
            "Split horizontally, stay right",
        ),
        (
            IconName::RowsPlusBottom,
            "纵向拆分并停留在上方",
            "Split vertically, stay top",
        ),
        (
            IconName::RowsPlusTop,
            "纵向拆分并停留在下方",
            "Split vertically, stay bottom",
        ),
    ];

    for (idx, (expected_icon, zh_label, en_label)) in expected_items.iter().enumerate() {
        let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
            pane: pane_spec_with("p-orig", "test.red_block"),
        });
        let orig = PaneId::new_static("p-orig");
        let nodes = h.manager.stage().pane_chrome_nodes(&orig).expect("nodes");
        let split_pt = h
            .headless
            .window(h.win)
            .expect("win")
            .node_geometry(nodes.split_button)
            .expect("btn")
            .world_rect
            .center();

        click_at(&mut h, split_pt);
        let pop_root = h
            .manager
            .stage()
            .active_popover_root()
            .expect("split menu open");
        let (item_center, btn_rect, pop_rect) = {
            let win = h.headless.window(h.win).expect("win");
            let theme = h.host.current_theme(h.headless.reactive());
            let split_vis = win.visual_style(nodes.split_button).expect("vis");
            assert!(split_vis.background.is_transparent());
            assert_eq!(split_vis.border.width.0, 0.0);
            assert_eq!(
                win.image_content(nodes.split_icon).expect("icon").tint,
                theme.palette.accent
            );
            let rows = win.children(pop_root);
            assert_eq!(rows.len(), 4);
            let row = rows[idx];
            assert_eq!(win.a11y_label(row), Some(*en_label));
            let row_children = win.children(row);
            assert_eq!(
                win.image_content(row_children[0])
                    .expect("icon")
                    .resource_id,
                expected_icon.resource_id()
            );
            (
                win.node_geometry(row).expect("row").world_rect.center(),
                win.node_geometry(nodes.split_button)
                    .expect("btn")
                    .world_rect,
                win.node_geometry(pop_root).expect("pop").world_rect,
            )
        };
        assert!(
            pop_rect.origin.y.value() >= btn_rect.origin.y.value() + btn_rect.size.height.value()
        );
        assert!(
            ((pop_rect.origin.x.value() + pop_rect.size.width.value())
                - (btn_rect.origin.x.value() + btn_rect.size.width.value()))
            .abs()
                <= 8.0
        );

        click_at(&mut h, item_center);
        h.pump_until_settled(50);
        assert_eq!(h.manager.stage().active_popover_root(), None);
        assert_eq!(h.manager.stage().pane_count(), 2);
        let ids = h.manager.stage().pane_ids();
        let other = ids
            .iter()
            .find(|id| *id != &orig)
            .expect("new pane")
            .clone();
        let r_orig = h.pane_rect(&orig);
        let r_new = h.pane_rect(&other);
        match idx {
            0 => assert!(r_orig.origin.x.value() < r_new.origin.x.value()),
            1 => assert!(r_orig.origin.x.value() > r_new.origin.x.value()),
            2 => assert!(r_orig.origin.y.value() < r_new.origin.y.value()),
            3 => assert!(r_orig.origin.y.value() > r_new.origin.y.value()),
            _ => unreachable!(),
        }

        let _ = zh_label;
    }

    let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: pane_spec_with("p-zh", "test.red_block"),
    });
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.host.language.set_language(reactive, Locale::ZhCn);
        h.manager.refresh_theme_or_locale(window, reactive, &h.host);
    }
    h.step_frame(16.0);
    let orig = PaneId::new_static("p-zh");
    let nodes = h.manager.stage().pane_chrome_nodes(&orig).expect("nodes");
    let split_pt = h
        .headless
        .window(h.win)
        .expect("win")
        .node_geometry(nodes.split_button)
        .expect("btn")
        .world_rect
        .center();
    click_at(&mut h, split_pt);
    let pop_root = h.manager.stage().active_popover_root().expect("zh menu");
    {
        let win = h.headless.window(h.win).expect("win");
        let rows = win.children(pop_root);
        assert_eq!(rows.len(), 4);
        for (i, (_, zh_label, _)) in expected_items.iter().enumerate() {
            assert_eq!(win.a11y_label(rows[i]), Some(*zh_label));
        }
    }

    click_at(&mut h, split_pt);
    assert_eq!(h.manager.stage().active_popover_root(), None);
    {
        let win = h.headless.window(h.win).expect("win");
        let theme = h.host.current_theme(h.headless.reactive());
        assert!(
            win.visual_style(nodes.split_button)
                .expect("vis")
                .background
                .is_transparent()
        );
        assert_eq!(
            win.image_content(nodes.split_icon).expect("icon").tint,
            theme.palette.text_secondary
        );
    }

    click_at(&mut h, split_pt);
    assert!(h.manager.stage().active_popover_root().is_some());
    click_at(&mut h, LogicalPoint::new(px(40.0), px(400.0)));
    assert_eq!(h.manager.stage().active_popover_root(), None);

    click_at(&mut h, split_pt);
    assert!(h.manager.stage().active_popover_root().is_some());
    h.headless.inject_input(
        h.win,
        InputKind::Key {
            code: KeyCode::Escape,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    );
    h.step_frame(16.0);
    assert_eq!(h.manager.stage().active_popover_root(), None);
}

#[test]
fn global_preemption_theme_refresh_and_reduce_motion() {
    let mut h = LifecycleHarness::build(three_pane_nested_right_layout());
    let a = PaneId::new_static("p-a");
    let b = PaneId::new_static("p-b");
    let c = PaneId::new_static("p-c");

    assert!(h.close(&c));
    h.step_frame(16.6);
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager.refresh_theme_or_locale(window, reactive, &h.host);
    }
    h.step_frame(16.6);
    assert!(h.manager.lifecycle_state().is_animating);
    h.pump_until_settled(45);
    assert_eq!(h.unmount_count(), 1);
    assert_eq!(h.manager.stage().pane_ids(), vec![a.clone(), b.clone()]);

    let d = h
        .split(&b, SplitOrientation::Vertical, SplitPlacement::After)
        .expect("split d");
    h.step_frame(16.6);
    assert!(h.manager.lifecycle_state().is_animating);
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .open_gallery(&a, window, reactive, &h.registry, &h.host)
        );
    }
    assert!(!h.manager.lifecycle_state().is_animating);
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .close_gallery(None, window, reactive, &h.registry, &h.host)
        );
    }
    h.pump_until_settled(40);
    assert_ne!(
        h.headless
            .window(h.win)
            .expect("win")
            .parent(h.manager.stage().pane_container(&d).expect("d")),
        Some(h.manager.stage().hidden_park_node())
    );

    assert!(h.close(&d));
    h.step_frame(16.6);
    let _ws2 = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager
            .add_workspace("Workspace 2", window, reactive, &h.registry, &h.host)
            .expect("add ws2")
    };
    assert!(!h.manager.lifecycle_state().is_animating);
    assert_eq!(h.manager.stage().pane_count(), 1);

    let mut rm = LifecycleHarness::build(two_pane_layout(0.5));
    {
        let (window, reactive) = rm.headless.window_and_reactive_mut(rm.win).expect("win");
        rm.host.theme.set_config(
            reactive,
            ThemeConfig {
                reduce_motion: true,
                ..ThemeConfig::default()
            },
        );
        window.set_reduce_motion(true);
    }
    let rm_left = PaneId::new_static("p-left");
    let rm_right = PaneId::new_static("p-right");
    let rm_added = rm
        .split(&rm_right, SplitOrientation::Vertical, SplitPlacement::After)
        .expect("rm split");
    assert!(
        !rm.manager
            .is_animating(rm.headless.window(rm.win).expect("win"))
    );
    rm.step_frame(16.0);
    let r_added = rm.pane_rect(&rm_added);
    let r_right = rm.pane_rect(&rm_right);
    assert!(
        (r_added.size.height.value() - 398.0).abs() <= 1.5,
        "rm_added={r_added:?} rm_right={r_right:?}"
    );
    assert!(rm.close(&rm_right));
    assert!(
        !rm.manager
            .is_animating(rm.headless.window(rm.win).expect("win"))
    );
    assert_eq!(rm.unmount_count(), 1);
    rm.step_frame(16.0);
    assert!((rm.pane_rect(&rm_added).size.height.value() - 800.0).abs() <= 1.5);
    assert_eq!(rm.manager.stage().pane_ids(), vec![rm_left, rm_added]);
}

#[derive(Clone, Debug)]
enum FuzzOp {
    Split {
        idx: usize,
        horiz: bool,
        before: bool,
    },
    Close {
        idx: usize,
    },
    Step {
        frames: u8,
    },
    ToggleMaxAndRestore {
        idx: usize,
    },
}

fn arb_fuzz_ops() -> impl Strategy<Value = Vec<FuzzOp>> {
    prop::collection::vec(
        prop_oneof![
            4 => (0usize..8, any::<bool>(), any::<bool>()).prop_map(|(idx, horiz, before)| FuzzOp::Split { idx, horiz, before }),
            4 => (0usize..8).prop_map(|idx| FuzzOp::Close { idx }),
            3 => (1u8..6).prop_map(|frames| FuzzOp::Step { frames }),
            1 => (0usize..8).prop_map(|idx| FuzzOp::ToggleMaxAndRestore { idx }),
        ],
        1..20,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn prop_concurrent_split_close_tick_preserves_tree_dom_and_partition_invariants(
        ops in arb_fuzz_ops()
    ) {
        let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
            pane: pane_spec_with("p-seed", "test.red_block"),
        });

        for op in ops {
            match op {
                FuzzOp::Split { idx, horiz, before } => {
                    let ids = h.manager.stage().pane_ids();
                    if ids.len() < 7 {
                        let target = ids[idx % ids.len()].clone();
                        let orient = if horiz { SplitOrientation::Horizontal } else { SplitOrientation::Vertical };
                        let place = if before { SplitPlacement::Before } else { SplitPlacement::After };
                        let _ = h.split(&target, orient, place);
                    }
                }
                FuzzOp::Close { idx } => {
                    let ids = h.manager.stage().pane_ids();
                    let target = ids[idx % ids.len()].clone();
                    let ok = h.close(&target);
                    if ids.len() <= 1 {
                        prop_assert!(!ok);
                    } else {
                        prop_assert!(ok);
                    }
                }
                FuzzOp::Step { frames } => {
                    for _ in 0..frames {
                        h.step_frame(16.6);
                    }
                }
                FuzzOp::ToggleMaxAndRestore { idx } => {
                    let ids = h.manager.stage().pane_ids();
                    let target = ids[idx % ids.len()].clone();
                    let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
                    let _ = h.manager.stage_mut().toggle_maximize(&target, window, reactive, &h.host);
                    let _ = h.manager.stage_mut().toggle_maximize(&target, window, reactive, &h.host);
                }
            }

            let logical_ids = h.manager.stage().pane_ids();
            prop_assert!(!logical_ids.is_empty());
            prop_assert_eq!(logical_ids.len(), h.manager.stage().pane_count());
            let snap_layout = h.manager.stage().snapshot_layout();
            let (round_trip, _) = SplitTree::from_layout(&snap_layout);
            prop_assert_eq!(round_trip.pane_ids(), logical_ids);
        }

        h.pump_until_settled(80);
        let win = h.headless.window(h.win).expect("win");
        prop_assert!(!h.manager.is_animating(win));
        let life = h.manager.lifecycle_state();
        prop_assert!(life.entering_panes.is_empty());
        prop_assert!(life.closing_panes.is_empty());
        prop_assert!(life.active_splits.is_empty());

        let ids = h.manager.stage().pane_ids();
        let tree_ids = h.manager.stage().tree().pane_ids();
        prop_assert_eq!(tree_ids.as_slice(), ids.as_slice());
        let hidden_park = h.manager.stage().hidden_park_node();
        for pid in &ids {
            let node = h.manager.stage().pane_container(pid).expect("container");
            prop_assert_ne!(win.parent(node), Some(hidden_park));
            prop_assert!(win.node_motion(node).is_effective_identity());
            prop_assert_eq!(
                win.visual_style(node).expect("vis").backdrop_blur.0,
                PANEL_BACKDROP_BLUR_PX
            );
        }

        let expected = h.manager.stage().tree().compute_pane_rects(
            LogicalRect::new(px(0.0), px(0.0), px(1200.0), px(800.0)),
            SASH_THICKNESS_PX,
        );
        for sid in h.manager.stage().tree().split_ids() {
            prop_assert!(h.manager.stage().sash_node(sid).is_some());
        }
        let mut total_area = 0.0f32;
        for pid in &ids {
            let r = h.pane_rect(pid);
            let exp = expected.get(pid).copied().expect("exp");
            prop_assert!(r.size.width.value() > 10.0 && r.size.height.value() > 10.0);
            if exp.size.width.value() >= 200.0 && exp.size.height.value() >= 120.0 {
                total_area += r.size.width.value() * r.size.height.value();
            }
        }
        if ids.len() == 1 {
            prop_assert!((total_area - 1200.0 * 800.0).abs() <= 2.0);
        }
    }
}

#[test]
fn pane_header_tint_only_buttons_tooltips_and_four_quadrant_gpu_centering_gate() {
    use ui::theme::MarketColorScheme;

    let mut h = LifecycleHarness::build(two_pane_layout(0.5));
    let left = PaneId::new_static("p-left");
    let nodes = h.manager.stage().pane_chrome_nodes(&left).expect("nodes");

    {
        let win = h.headless.window(h.win).expect("win");
        let theme = h.host.current_theme(h.headless.reactive());
        for (btn, ic, expected_rest) in [
            (nodes.drag_handle, nodes.drag_icon, theme.palette.text_muted),
            (
                nodes.select_widget_button,
                nodes.select_widget_icon,
                theme.palette.text_secondary,
            ),
            (
                nodes.maximize_button,
                nodes.maximize_icon,
                theme.palette.text_secondary,
            ),
            (
                nodes.split_button,
                nodes.split_icon,
                theme.palette.text_secondary,
            ),
            (
                nodes.close_button,
                nodes.close_icon,
                theme.palette.text_secondary,
            ),
        ] {
            let vis = win.visual_style(btn).expect("vis");
            assert!(vis.background.is_transparent());
            assert_eq!(vis.border.width.0, 0.0);
            assert_eq!(win.image_content(ic).expect("ic").tint, expected_rest);
        }
    }

    let close_pt = h
        .headless
        .window(h.win)
        .expect("win")
        .node_rect(nodes.close_button)
        .expect("close")
        .center();
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: close_pt,
            modifiers: Modifiers::empty(),
        },
    );
    h.step_frame(200.0);
    {
        let win = h.headless.window(h.win).expect("win");
        let theme = h.host.current_theme(h.headless.reactive());
        let close_slot = win.gpu_motion_slot(nodes.close_icon);
        let exp_primary = theme.palette.text_primary.to_premul_linear();
        let danger = theme.palette.danger.to_premul_linear();
        for (actual, expected) in close_slot.color_override.iter().zip(exp_primary.iter()) {
            assert!((actual - expected).abs() <= 0.02);
        }
        let max_danger_diff = close_slot.color_override[..3]
            .iter()
            .zip(danger[..3].iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(max_danger_diff > 0.2);
        assert!(
            win.visual_style(nodes.close_button)
                .expect("vis")
                .background
                .is_transparent()
        );
    }

    let en_tips = [
        (nodes.drag_handle, "Drag pane"),
        (nodes.select_widget_button, "Select widget"),
        (nodes.maximize_button, "Maximize"),
        (nodes.split_button, "Split pane"),
        (nodes.close_button, "Close pane"),
    ];
    for (idx, &(btn, expected)) in en_tips.iter().enumerate() {
        let pt = h
            .headless
            .window(h.win)
            .expect("win")
            .node_rect(btn)
            .expect("btn")
            .center();
        let out = h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: pt,
                modifiers: Modifiers::empty(),
            },
        );
        if btn == nodes.drag_handle {
            assert_eq!(out.cursor, Cursor::Grab);
        }
        h.step_frame(if idx == 0 { 500.0 } else { 16.0 });
        let win = h.headless.window(h.win).expect("win");
        let (anchor, tip_root) = win.active_tooltip().expect("en tooltip visible");
        assert_eq!(anchor, btn);
        assert_eq!(win.a11y_label(tip_root), Some(expected));
    }

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.host.language.set_language(reactive, Locale::ZhCn);
        h.manager.refresh_theme_or_locale(window, reactive, &h.host);
    }
    h.step_frame(16.0);
    let zh_tips = [
        (nodes.drag_handle, "拖动面板"),
        (nodes.select_widget_button, "选择部件"),
        (nodes.maximize_button, "最大化"),
        (nodes.split_button, "拆分面板"),
        (nodes.close_button, "关闭面板"),
    ];
    for &(btn, expected) in &zh_tips {
        let pt = h
            .headless
            .window(h.win)
            .expect("win")
            .node_rect(btn)
            .expect("btn")
            .center();
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: pt,
                modifiers: Modifiers::empty(),
            },
        );
        h.step_frame(16.0);
        let win = h.headless.window(h.win).expect("win");
        let (anchor, tip_root) = win.active_tooltip().expect("zh tooltip visible");
        assert_eq!(anchor, btn);
        assert_eq!(win.a11y_label(tip_root), Some(expected));
    }

    let drag_pt = h
        .headless
        .window(h.win)
        .expect("win")
        .node_rect(nodes.drag_handle)
        .expect("drag")
        .center();
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: drag_pt,
            modifiers: Modifiers::empty(),
        },
    );
    h.step_frame(16.0);
    assert!(
        h.headless
            .window(h.win)
            .expect("win")
            .active_tooltip()
            .is_some()
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: drag_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(
        h.headless.window(h.win).expect("win").active_tooltip(),
        None
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: drag_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.step_frame(16.0);

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .stage_mut()
                .toggle_maximize(&left, window, reactive, &h.host)
        );
    }
    h.step_frame(16.0);
    let max_pt = h
        .headless
        .window(h.win)
        .expect("win")
        .node_rect(nodes.maximize_button)
        .expect("max")
        .center();
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: max_pt,
            modifiers: Modifiers::empty(),
        },
    );
    h.step_frame(500.0);
    {
        let win = h.headless.window(h.win).expect("win");
        let (anchor, tip_root) = win.active_tooltip().expect("restore tooltip");
        assert_eq!(anchor, nodes.maximize_button);
        assert_eq!(win.a11y_label(tip_root), Some("还原"));
    }

    for &scale in &[1.0f32, 1.25, 1.5] {
        for &(rh, rv) in &[(0.5f32, 0.5f32), (0.37, 0.41), (0.33, 0.63)] {
            let quad_layout = WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::clamped(rh),
                head: Box::new(WorkspaceLayout::Split {
                    orientation: SplitOrientation::Vertical,
                    ratio: SplitRatio::clamped(rv),
                    head: Box::new(WorkspaceLayout::Pane {
                        pane: pane_spec_with("p-tl", "test.red_block"),
                    }),
                    tail: Box::new(WorkspaceLayout::Pane {
                        pane: pane_spec_with("p-bl", "test.red_block"),
                    }),
                }),
                tail: Box::new(WorkspaceLayout::Split {
                    orientation: SplitOrientation::Vertical,
                    ratio: SplitRatio::clamped(rv),
                    head: Box::new(WorkspaceLayout::Pane {
                        pane: pane_spec_with("p-tr", "test.red_block"),
                    }),
                    tail: Box::new(WorkspaceLayout::Pane {
                        pane: pane_spec_with("p-br", "test.red_block"),
                    }),
                }),
            };
            let mut qh = LifecycleHarness::build(quad_layout);
            qh.headless.resize_window(
                qh.win,
                LogicalSize::new(px(1280.0), px(860.0)),
                ScaleFactor::new(scale),
            );
            {
                let (window, reactive) = qh.headless.window_and_reactive_mut(qh.win).expect("w");
                qh.host.theme.set_config(
                    reactive,
                    ThemeConfig {
                        market_scheme: MarketColorScheme::International,
                        reduce_motion: true,
                    },
                );
                qh.manager
                    .refresh_theme_or_locale(window, reactive, &qh.host);
            }
            qh.step_frame(16.0);
            qh.step_frame(16.0);

            let check_gpu = (scale - 1.25).abs() < 1e-4;
            let frame = check_gpu.then(|| qh.headless.readback(qh.win).expect("readback"));
            let win = qh.headless.window(qh.win).expect("win");
            for pid_str in ["p-tl", "p-tr", "p-bl", "p-br"] {
                let pid = PaneId::new_static(pid_str);
                let pn = qh.manager.stage().pane_chrome_nodes(&pid).expect("pn");
                let inner_row = win.children(pn.header_row)[0];
                let hg = win.node_geometry(inner_row).expect("hdr").physical_rect;
                for (bname, btn, ic, symmetric) in [
                    ("drag", pn.drag_handle, pn.drag_icon, true),
                    (
                        "select",
                        pn.select_widget_button,
                        pn.select_widget_icon,
                        false,
                    ),
                    ("max", pn.maximize_button, pn.maximize_icon, true),
                    ("split", pn.split_button, pn.split_icon, true),
                    ("close", pn.close_button, pn.close_icon, true),
                ] {
                    let bg = win.node_geometry(btn).expect("bg").physical_rect;
                    let ig = win.node_geometry(ic).expect("ig").physical_rect;
                    let img = win.image_content(ic).expect("img");
                    let (l, r) = (
                        (ig[0] - bg[0]) as i32,
                        ((bg[0] + bg[2]) - (ig[0] + ig[2])) as i32,
                    );
                    let (t, b) = (
                        (ig[1] - bg[1]) as i32,
                        ((bg[1] + bg[3]) - (ig[1] + ig[3])) as i32,
                    );
                    let (ht, hb) = (
                        (bg[1] - hg[1]) as i32,
                        ((hg[1] + hg[3]) - (bg[1] + bg[3])) as i32,
                    );
                    assert_eq!(
                        (l, t),
                        (r, b),
                        "scale={scale} ratio=({rh},{rv}) pane={pid_str} btn={bname} bg={bg:?} ig={ig:?}"
                    );
                    assert!(
                        (ht - hb).abs() <= 1,
                        "header vertical mismatch scale={scale} pane={pid_str} btn={bname}: ht={ht} hb={hb}"
                    );
                    assert_eq!(
                        (img.image.width, img.image.height),
                        (ig[2] as u32, ig[3] as u32),
                        "raster mismatch scale={scale} pane={pid_str} btn={bname}"
                    );

                    if symmetric && let Some(ref fb) = frame {
                        let (bx0, by0, bw, bh) =
                            (bg[0] as u32, bg[1] as u32, bg[2] as u32, bg[3] as u32);
                        let bg_px = fb.pixel_at(bx0 + 1, by0 + 1);
                        let (mut wsum, mut wx, mut wy) = (0.0f64, 0.0f64, 0.0f64);
                        for dy in 1..bh - 1 {
                            for dx in 1..bw - 1 {
                                let p = fb.pixel_at(bx0 + dx, by0 + dy);
                                let diff = (p[0] as i32 - bg_px[0] as i32).abs()
                                    + (p[1] as i32 - bg_px[1] as i32).abs()
                                    + (p[2] as i32 - bg_px[2] as i32).abs();
                                if diff > 12 {
                                    let f = diff as f64;
                                    wsum += f;
                                    wx += (dx as f64 + 0.5) * f;
                                    wy += (dy as f64 + 0.5) * f;
                                }
                            }
                        }
                        assert!(wsum > 100.0, "empty icon render {pid_str}/{bname}");
                        let cx = wx / wsum;
                        let cy = wy / wsum;
                        assert!(
                            (cx - bw as f64 * 0.5).abs() <= 0.06
                                && (cy - bh as f64 * 0.5).abs() <= 0.06,
                            "GPU pixel centroid off-center ratio=({rh},{rv}) {pid_str}/{bname}: ({cx:.3},{cy:.3}) vs ({:.2},{:.2})",
                            bw as f64 * 0.5,
                            bh as f64 * 0.5
                        );
                    }
                }
            }
        }
    }
}
