use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use i18n::{catalog::I18n, locale::Locale, translate::Translate};
use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    venue::{CapabilityId, VenueId, VenueRoute},
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui::{
    event::{InputKind, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{CornerRadii, LogicalPoint, LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle},
    theme::{ThemeConfig, ThemeSignal},
};
use widget::{
    contract::{DetachMode, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    identity::WidgetId,
    instrument_tabs::{
        InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot, InstrumentTabs,
        InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
    },
    pane::{
        tree::{DockZone, SplitPlacement},
        workspace::{SASH_THICKNESS_PX, StageEnv, WorkspaceManager},
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WidgetConfig, WidgetConfigSchemaVersion,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::WidgetHost,
    warm_cache::WorkspaceWarmCache,
};

fn test_translate() -> Translate {
    let yaml = "widget:\n  empty:\n    title: Empty Pane\n    hint: Choose a widget\n  tab:\n    new: New Tab\n  mock:\n    candle: Candlestick\n    note: Notes\nwindow:\n  pane:\n    select_widget: Select Widget\n";
    let i18n = I18n::from_yaml(yaml, yaml).expect("i18n");
    Translate::new(Arc::new(i18n), Locale::En)
}

fn sel(scope: &str, digit: char) -> InstrumentSelection {
    let raw = format!("listing-id/v1/{}", digit.to_string().repeat(64));
    InstrumentSelection::new(ListingKey::new(
        VenueRoute::new(VenueId::Binance, scope),
        raw,
    ))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct NoteConfig {
    label: SmolStr,
}

impl WidgetConfig for NoteConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct MountCounter(AtomicUsize);

struct NoteWidget {
    config: NoteConfig,
}

impl Widget for NoteWidget {
    type Config = NoteConfig;
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.note"),
        "widget.mock.note",
        WidgetCategory::Intelligence,
        IconName::Info,
        WidgetConfigSchemaVersion::V1,
    )
    .with_min_size(200.0, 120.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        if let Some(counter) = ctx.host.service::<MountCounter>() {
            counter.0.fetch_add(1, Ordering::SeqCst);
        }
        ctx.ui.mount_text(
            init.body_slot,
            SmolStr::new_static("note body"),
            ui::theme::TextRole::Body,
            ctx.ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        Self {
            config: init.config,
        }
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct MockCandleTabConfig {
    interval_secs: u32,
}

impl WidgetConfig for MockCandleTabConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

#[derive(Clone, Debug, PartialEq)]
struct MockCandleWarm {
    candle_count: usize,
    zoom: f32,
}

struct MockCandleBody {
    last_warm_loaded: Option<MockCandleWarm>,
}

impl InstrumentTabBehavior for MockCandleBody {
    type TabConfig = MockCandleTabConfig;
    type TabWarm = MockCandleWarm;

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
        self.last_warm_loaded = tab.warm.clone();
        if tab.warm.is_none() && tab.selection.is_some() {
            tab.warm = Some(MockCandleWarm {
                candle_count: 180,
                zoom: 12.5,
            });
        }
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
        if tab.selection.is_some() && tab.warm.is_none() {
            tab.warm = Some(MockCandleWarm {
                candle_count: 180,
                zoom: 12.5,
            });
        }
    }
}

struct MockCandleWidget<const ALLOW_DUP: bool = true> {
    tabs: InstrumentTabs<MockCandleTabConfig, MockCandleWarm>,
    body: MockCandleBody,
    reject_merge: bool,
}

impl<const ALLOW_DUP: bool> MockCandleWidget<ALLOW_DUP> {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::Candlesticks);

    fn tabs(&self) -> &InstrumentTabs<MockCandleTabConfig, MockCandleWarm> {
        &self.tabs
    }

    fn last_warm_loaded(&self) -> Option<&MockCandleWarm> {
        self.body.last_warm_loaded.as_ref()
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

impl<const ALLOW_DUP: bool> Widget for MockCandleWidget<ALLOW_DUP> {
    type Config = InstrumentTabsConfig<MockCandleTabConfig>;
    type Warm = InstrumentTabsWarm<MockCandleWarm>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static(if ALLOW_DUP {
            "test.candlestick"
        } else {
            "test.orderbook"
        }),
        "widget.mock.candle",
        WidgetCategory::Market,
        IconName::Terminal,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        ctx.ui.mount_text(
            init.body_slot,
            SmolStr::new_static("candle"),
            ui::theme::TextRole::Body,
            ctx.ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        let mut body = MockCandleBody {
            last_warm_loaded: None,
        };
        let tabs = InstrumentTabs::mount(
            init.header_slot,
            init.config,
            init.warm,
            InstrumentTabsOptions {
                widget_id: Self::DESCRIPTOR.id,
                capability: Self::CAPABILITY,
                allow_duplicate_instruments: ALLOW_DUP,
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

#[test]
fn split_dock_swap_maximize_preserve_live_widgets_without_remount() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Pane Layout Test",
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
    let counter = Arc::new(MountCounter(AtomicUsize::new(0)));
    host.services.insert(Arc::clone(&counter));

    let mut registry = WidgetRegistry::new();
    registry.register_widget::<NoteWidget>().expect("register");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };

    let doc = WorkspacesDocument::single_default("Desk 1");
    let mut manager = {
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

    let pane_a = manager.stage().pane_ids()[0].clone();
    assert_eq!(manager.stage().pane_follow_group(&pane_a), None);

    let note_id = WidgetId::new_static("test.note");
    let (pane_b, pane_c) = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.set_pane_widget(&pane_a, &note_id, window, reactive, &registry, &host));
        let b = manager
            .split_pane(
                &pane_a,
                SplitOrientation::Horizontal,
                SplitPlacement::After,
                &mut StageEnv::new(window, reactive, &registry, &host),
            )
            .expect("split b");
        assert_eq!(manager.stage().pane_follow_group(&b), None);
        assert!(manager.set_pane_widget(&b, &note_id, window, reactive, &registry, &host));
        let c = manager
            .split_pane(
                &b,
                SplitOrientation::Vertical,
                SplitPlacement::After,
                &mut StageEnv::new(window, reactive, &registry, &host),
            )
            .expect("split c");
        assert!(manager.set_pane_widget(&c, &note_id, window, reactive, &registry, &host));
        (b, c)
    };
    assert_eq!(counter.0.load(Ordering::SeqCst), 3);

    headless.step_window(win, 16.6).expect("step");
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.stage_mut().dock_pane(
            &pane_c,
            &pane_a,
            DockZone::Left,
            window,
            reactive,
            &host
        ));
        assert!(
            manager
                .stage_mut()
                .swap_panes(&pane_a, &pane_b, window, reactive, &host)
        );
        assert!(
            manager
                .stage_mut()
                .toggle_maximize(&pane_a, window, reactive, &host)
        );
    }
    assert_eq!(manager.stage().maximized_pane(), Some(&pane_a));
    headless.step_window(win, 16.6).expect("step");
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(
            manager
                .stage_mut()
                .toggle_maximize(&pane_a, window, reactive, &host)
        );
    }
    assert_eq!(manager.stage().maximized_pane(), None);
    headless.step_window(win, 16.6).expect("step");

    assert_eq!(counter.0.load(Ordering::SeqCst), 3);
    for pid in [&pane_a, &pane_b, &pane_c] {
        let node = manager.stage().pane_container(pid).expect("pane container");
        let geom = headless
            .window(win)
            .expect("win")
            .node_geometry(node)
            .expect("geometry");
        assert!(geom.world_rect.size.width.value() >= 200.0);
        assert!(geom.world_rect.size.height.value() >= 120.0);
    }
}

#[test]
fn ratio_is_immutable_under_shrink_and_sash_drag_cancel_restores_exact_ratio() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Ratio Test",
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
    let registry = WidgetRegistry::new();
    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };

    let p1 = PaneSpec::empty();
    let p2 = PaneSpec::empty();
    let p3 = PaneSpec::empty();
    let p1_id = p1.id.clone();
    let p2_id = p2.id.clone();
    let p3_id = p3.id.clone();
    let ws_id = WorkspaceId::new_static("ws-ratio");
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        entries: vec![WorkspaceEntry {
            id: ws_id.clone(),
            name: SmolStr::new_static("Ratio"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.68).expect("valid"),
                head: Box::new(WorkspaceLayout::Pane { pane: p1 }),
                tail: Box::new(WorkspaceLayout::Split {
                    orientation: SplitOrientation::Vertical,
                    ratio: SplitRatio::new(0.35).expect("valid"),
                    head: Box::new(WorkspaceLayout::Pane { pane: p2 }),
                    tail: Box::new(WorkspaceLayout::Pane { pane: p3 }),
                }),
            },
        }],
        active: Some(ws_id),
        widget_defaults: Default::default(),
    };

    let mut manager = {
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
    headless.step_window(win, 16.6).expect("step");

    let splits = manager.stage().tree().split_ids();
    assert_eq!(splits.len(), 2);
    let h_split = splits[0];
    let v_split = splits[1];

    headless.resize_window(
        win,
        LogicalSize::new(px(300.0), px(200.0)),
        ScaleFactor::ONE,
    );
    headless.step_window(win, 16.6).expect("step");

    for pid in [&p1_id, &p2_id, &p3_id] {
        let node = manager.stage().pane_container(pid).expect("container");
        let geom = headless
            .window(win)
            .expect("win")
            .node_geometry(node)
            .expect("geom");
        assert!(geom.world_rect.size.height.value() >= 100.0);
        assert!(geom.world_rect.size.width.value() >= 100.0);
    }

    headless.resize_window(
        win,
        LogicalSize::new(px(1200.0), px(800.0)),
        ScaleFactor::ONE,
    );
    headless.step_window(win, 16.6).expect("step");

    assert_eq!(
        manager.stage().tree().ratio(h_split),
        Some(SplitRatio::new(0.68).expect("valid"))
    );
    assert_eq!(
        manager.stage().tree().ratio(v_split),
        Some(SplitRatio::new(0.35).expect("valid"))
    );

    assert!(manager.stage_mut().begin_sash_drag(
        h_split,
        LogicalPoint::new(px(800.0), px(400.0)),
        headless.window_mut(win).expect("win"),
    ));
    assert!(manager.stage_mut().update_sash_drag(
        LogicalPoint::new(px(500.0), px(400.0)),
        headless.window_mut(win).expect("win"),
    ));
    assert_ne!(
        manager.stage().tree().ratio(h_split),
        Some(SplitRatio::new(0.68).expect("valid"))
    );
    assert!(
        manager
            .stage_mut()
            .cancel_sash_drag(headless.window_mut(win).expect("win"))
    );
    assert_eq!(
        manager.stage().tree().ratio(h_split),
        Some(SplitRatio::new(0.68).expect("valid"))
    );
}

#[test]
fn tab_drag_out_to_split_moves_tab_config_and_warm_snapshot() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Tabs Drag Test",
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
        .register_widget::<MockCandleWidget<true>>()
        .expect("register");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let doc = WorkspacesDocument::single_default("Tabs");
    let mut manager = {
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

    let pane_a = manager.stage().pane_ids()[0].clone();
    let candle_id = WidgetId::new_static("test.candlestick");
    let new_pane = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.set_pane_widget(&pane_a, &candle_id, window, reactive, &registry, &host));
        let first_tab = manager
            .stage()
            .pane_widget_ref::<MockCandleWidget<true>>(&pane_a)
            .expect("w")
            .tabs()
            .tab_ids()[0]
            .clone();
        assert_eq!(
            manager
                .stage_mut()
                .with_pane_widget(&pane_a, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<MockCandleWidget<true>>()
                        .expect("w")
                        .replace_tab_selection(&first_tab, sel("perp", 'a'), ctx)
                }),
            Some(true)
        );
        let eth_tab = manager
            .stage_mut()
            .with_pane_widget(&pane_a, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<MockCandleWidget<true>>()
                    .expect("w")
                    .add_tab(Some(sel("perp", 'b')), true, ctx)
            })
            .expect("eth tab");
        let _sol_tab = manager
            .stage_mut()
            .with_pane_widget(&pane_a, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<MockCandleWidget<true>>()
                    .expect("w")
                    .add_tab(Some(sel("perp", 'c')), true, ctx)
            })
            .expect("sol tab");
        assert_eq!(
            manager
                .stage()
                .pane_widget_ref::<MockCandleWidget<true>>(&pane_a)
                .expect("w")
                .tabs()
                .tab_count(),
            3
        );
        manager
            .detach_and_split(
                &pane_a,
                eth_tab.as_str(),
                &pane_a,
                DockZone::Right,
                &mut StageEnv::new(window, reactive, &registry, &host),
            )
            .expect("dragged out")
    };

    assert_eq!(manager.stage().pane_count(), 2);
    assert_eq!(manager.stage().pane_follow_group(&new_pane), None);
    let remaining = manager
        .stage()
        .pane_widget_ref::<MockCandleWidget<true>>(&pane_a)
        .expect("remaining");
    assert_eq!(remaining.tabs().tab_count(), 2);
    let moved = manager
        .stage()
        .pane_widget_ref::<MockCandleWidget<true>>(&new_pane)
        .expect("moved");
    assert_eq!(moved.tabs().tab_count(), 1);
    assert_eq!(moved.tabs().tabs()[0].selection, Some(sel("perp", 'b')));
    assert!(moved.tabs().tabs()[0].pinned);
    assert_eq!(
        moved.last_warm_loaded(),
        Some(&MockCandleWarm {
            candle_count: 180,
            zoom: 12.5,
        })
    );

    let snapshot = manager.snapshot_document();
    let WorkspaceLayout::Split { tail, .. } = &snapshot.entries[0].layout else {
        panic!("expected split layout after tab drag-out");
    };
    let WorkspaceLayout::Pane { pane } = tail.as_ref() else {
        panic!("expected pane leaf");
    };
    assert_eq!(pane.follow_group, None);
    let PaneContentSpec::Widget {
        widget_id,
        config: Some(cfg),
    } = &pane.content
    else {
        panic!("expected widget content");
    };
    assert_eq!(widget_id.as_str(), "test.candlestick");
    let decoded: InstrumentTabsConfig<MockCandleTabConfig> = cfg.decode().expect("decode");
    assert_eq!(decoded.tabs.len(), 1);
}

#[test]
fn cross_pane_merge_supports_exact_insert_center_append_single_tab_to_empty_and_rejection() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Merge Test",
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
        .register_widget::<MockCandleWidget<true>>()
        .expect("reg dup");
    registry
        .register_widget::<MockCandleWidget<false>>()
        .expect("reg nodup");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let p_a = PaneId::new_static("p-a");
    let p_b = PaneId::new_static("p-b");
    let ws = WorkspaceId::new_static("ws-merge");
    let cfg_a = InstrumentTabsConfig::<MockCandleTabConfig>::from_tabs(
        vec![
            InstrumentTabEntry::with_selection(sel("perp", 'a'), true),
            InstrumentTabEntry::with_selection(sel("perp", 'b'), true),
        ],
        0,
    );
    let cfg_b = InstrumentTabsConfig::<MockCandleTabConfig>::from_tabs(
        vec![
            InstrumentTabEntry::with_selection(sel("perp", 'c'), true),
            InstrumentTabEntry::with_selection(sel("perp", 'd'), true),
        ],
        0,
    );
    let initial_ratio = SplitRatio::new(0.37).expect("ratio");
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        entries: vec![WorkspaceEntry {
            id: ws.clone(),
            name: SmolStr::new_static("Merge"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: initial_ratio,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: p_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("test.candlestick"),
                            config: Some(VersionedWidgetConfig::encode(&cfg_a).expect("cfg_a")),
                        },
                        follow_group: None,
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: p_b.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("test.candlestick"),
                            config: Some(VersionedWidgetConfig::encode(&cfg_b).expect("cfg_b")),
                        },
                        follow_group: None,
                    },
                }),
            },
        }],
        active: Some(ws),
        widget_defaults: Default::default(),
    };

    let mut manager = {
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
    let root_split = manager.stage().tree().split_ids()[0];
    headless.step_window(win, 16.0).expect("step");

    let tab_a1 = cfg_a.tabs[0].id.clone();
    let tab_a2 = cfg_a.tabs[1].id.clone();

    let (header_insert_1_pt, pane_b_center_pt) = {
        let w = headless.window(win).expect("win");
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandleWidget<true>>(&p_b)
            .expect("b")
            .tabs()
            .strip();
        let t0_r = w
            .node_geometry(strip.tab_node_at(0).expect("t0"))
            .expect("t0r")
            .world_rect;
        let t1_r = w
            .node_geometry(strip.tab_node_at(1).expect("t1"))
            .expect("t1r")
            .world_rect;
        let mid_pt = LogicalPoint::new(
            px((t0_r.origin.x.value() + t0_r.size.width.value() + t1_r.origin.x.value()) * 0.5),
            t0_r.center().y,
        );
        let pb_node = manager.stage().pane_container(&p_b).expect("pb");
        let pb_center = w.node_geometry(pb_node).expect("pbr").world_rect.center();
        (mid_pt, pb_center)
    };

    manager
        .stage_mut()
        .pane_widget_mut::<MockCandleWidget<true>>(&p_b)
        .expect("b")
        .set_reject_merge(true);
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(!manager.detach_and_merge(
            &p_a,
            tab_a1.as_str(),
            &p_b,
            header_insert_1_pt,
            &mut StageEnv::new(window, reactive, &registry, &host),
        ));
    }
    assert_eq!(
        manager
            .stage()
            .pane_widget_ref::<MockCandleWidget<true>>(&p_a)
            .expect("a")
            .tabs()
            .tab_count(),
        2
    );
    assert_eq!(
        manager
            .stage()
            .pane_widget_ref::<MockCandleWidget<true>>(&p_b)
            .expect("b")
            .tabs()
            .tab_count(),
        2
    );

    manager
        .stage_mut()
        .pane_widget_mut::<MockCandleWidget<true>>(&p_b)
        .expect("b")
        .set_reject_merge(false);
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.detach_and_merge(
            &p_a,
            tab_a1.as_str(),
            &p_b,
            header_insert_1_pt,
            &mut StageEnv::new(window, reactive, &registry, &host),
        ));
    }
    {
        let wb = manager
            .stage()
            .pane_widget_ref::<MockCandleWidget<true>>(&p_b)
            .expect("b");
        let sels: Vec<_> = wb
            .tabs()
            .tabs()
            .iter()
            .map(|t| t.selection.clone())
            .collect();
        assert_eq!(
            sels,
            vec![
                Some(sel("perp", 'c')),
                Some(sel("perp", 'a')),
                Some(sel("perp", 'd'))
            ]
        );
        assert_eq!(wb.tabs().active_tab_index(), 1);
    }

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.detach_and_merge(
            &p_a,
            tab_a2.as_str(),
            &p_b,
            pane_b_center_pt,
            &mut StageEnv::new(window, reactive, &registry, &host),
        ));
    }
    assert_eq!(manager.stage().pane_count(), 2);
    assert_eq!(
        manager.stage().tree().ratio(root_split),
        Some(initial_ratio)
    );
    assert!(
        manager
            .stage()
            .pane_widget_ref::<MockCandleWidget<true>>(&p_a)
            .is_none()
    );
    let snap = manager.snapshot_document();
    let WorkspaceLayout::Split { head, .. } = &snap.entries[0].layout else {
        panic!("expected split");
    };
    let WorkspaceLayout::Pane { pane } = head.as_ref() else {
        panic!("expected pane");
    };
    assert!(matches!(pane.content, PaneContentSpec::Empty));
    {
        let wb = manager
            .stage()
            .pane_widget_ref::<MockCandleWidget<true>>(&p_b)
            .expect("b");
        let sels: Vec<_> = wb
            .tabs()
            .tabs()
            .iter()
            .map(|t| t.selection.clone())
            .collect();
        assert_eq!(
            sels,
            vec![
                Some(sel("perp", 'c')),
                Some(sel("perp", 'a')),
                Some(sel("perp", 'd')),
                Some(sel("perp", 'b')),
            ]
        );
        assert_eq!(wb.tabs().active_tab_index(), 3);
    }

    let dup_a = sel("perp", 'a');
    let mut temp_warm = WorkspaceWarmCache::default();
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        let dup_cfg = InstrumentTabsConfig::<MockCandleTabConfig>::single(dup_a.clone());
        assert!(manager.stage_mut().set_pane_content(
            &p_a,
            PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("test.candlestick"),
                config: Some(VersionedWidgetConfig::encode(&dup_cfg).expect("dup")),
            },
            &mut StageEnv::new(window, reactive, &registry, &host),
            &mut temp_warm,
        ));
        assert!(manager.detach_and_merge(
            &p_a,
            dup_cfg.tabs[0].id.as_str(),
            &p_b,
            pane_b_center_pt,
            &mut StageEnv::new(window, reactive, &registry, &host),
        ));
    }
    assert_eq!(
        manager
            .stage()
            .pane_widget_ref::<MockCandleWidget<true>>(&p_b)
            .expect("b")
            .tabs()
            .tab_count(),
        5
    );

    let ob_a_cfg = InstrumentTabsConfig::<MockCandleTabConfig>::single(dup_a.clone());
    let mut ob_b_cfg = InstrumentTabsConfig::<MockCandleTabConfig>::from_tabs(
        vec![
            InstrumentTabEntry::with_selection(sel("perp", 'e'), true),
            InstrumentTabEntry::with_selection(dup_a, false),
        ],
        0,
    );
    let existing_b_id = ob_b_cfg.tabs[1].id.clone();
    ob_b_cfg.active_tab = 0;
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.stage_mut().set_pane_content(
            &p_a,
            PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("test.orderbook"),
                config: Some(VersionedWidgetConfig::encode(&ob_a_cfg).expect("oba")),
            },
            &mut StageEnv::new(window, reactive, &registry, &host),
            &mut temp_warm,
        ));
        assert!(manager.stage_mut().set_pane_content(
            &p_b,
            PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("test.orderbook"),
                config: Some(VersionedWidgetConfig::encode(&ob_b_cfg).expect("obb")),
            },
            &mut StageEnv::new(window, reactive, &registry, &host),
            &mut temp_warm,
        ));
        assert!(manager.detach_and_merge(
            &p_a,
            ob_a_cfg.tabs[0].id.as_str(),
            &p_b,
            pane_b_center_pt,
            &mut StageEnv::new(window, reactive, &registry, &host),
        ));
    }
    let ob_b = manager
        .stage()
        .pane_widget_ref::<MockCandleWidget<false>>(&p_b)
        .expect("ob_b");
    assert_eq!(ob_b.tabs().tab_count(), 2);
    assert_eq!(ob_b.tabs().active_tab_id(), Some(existing_b_id));
    assert!(ob_b.tabs().tabs()[1].pinned);
    assert!(
        manager
            .stage()
            .pane_widget_ref::<MockCandleWidget<false>>(&p_a)
            .is_none()
    );
}

#[test]
fn sash_visual_states_and_drag_cursor_stay_locked_for_both_orientations() {
    assert_eq!(SASH_THICKNESS_PX, 4.0);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Sash Visual & Cursor Test",
            LogicalSize::new(px(1200.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme_signal = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
    let host = WidgetHost::new(
        headless.reactive_mut(),
        rt.handle().clone(),
        Dispatcher::new(),
        theme_signal,
        test_translate(),
    );
    let registry = WidgetRegistry::new();
    let theme = host.current_theme(headless.reactive());
    let canvas = {
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), Arc::clone(&theme));
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };

    let ws_id = WorkspaceId::new_static("ws-sash");
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        entries: vec![WorkspaceEntry {
            id: ws_id.clone(),
            name: SmolStr::new_static("Sash"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec::empty(),
                }),
                tail: Box::new(WorkspaceLayout::Split {
                    orientation: SplitOrientation::Vertical,
                    ratio: SplitRatio::HALF,
                    head: Box::new(WorkspaceLayout::Pane {
                        pane: PaneSpec::empty(),
                    }),
                    tail: Box::new(WorkspaceLayout::Pane {
                        pane: PaneSpec::empty(),
                    }),
                }),
            },
        }],
        active: Some(ws_id),
        widget_defaults: Default::default(),
    };

    let mut manager = {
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
    headless.step_window(win, 16.0).expect("step");

    let splits = manager.stage().tree().split_ids();
    assert_eq!(splits.len(), 2);
    let cases = [
        (splits[0], SplitOrientation::Horizontal, Cursor::ResizeEw),
        (splits[1], SplitOrientation::Vertical, Cursor::ResizeNs),
    ];

    for (split_id, orientation, expected_cursor) in cases {
        let sash = manager.stage().sash_node(split_id).expect("sash node");
        let sash_rect = {
            let w = headless.window(win).expect("win");
            assert!(w.children(sash).is_empty());
            let vis = w.visual_style(sash).expect("sash vis");
            assert!(vis.background.is_transparent());
            assert_eq!(vis.corner_radius, CornerRadii::all(theme.radius.base));
            let st = w.state_style(sash).expect("sash state style");
            assert_eq!(st.rest.fill.expect("rest fill").alpha(), 0.0);
            assert!(
                (st.hover.expect("hover").fill.expect("hover fill").alpha() - 0.60).abs() < 1e-4
            );
            assert_eq!(
                st.pressed.expect("pressed").fill.expect("pressed fill"),
                theme.palette.accent
            );
            w.node_geometry(sash).expect("sash geom").world_rect
        };

        match orientation {
            SplitOrientation::Horizontal => {
                assert!((sash_rect.size.width.value() - 4.0).abs() < 0.5);
                assert!(sash_rect.size.height.value() > 100.0);
            }
            SplitOrientation::Vertical => {
                assert!((sash_rect.size.height.value() - 4.0).abs() < 0.5);
                assert!(sash_rect.size.width.value() > 100.0);
            }
        }

        let center = LogicalPoint::new(
            px(sash_rect.origin.x.value() + sash_rect.size.width.value() * 0.5),
            px(sash_rect.origin.y.value() + sash_rect.size.height.value() * 0.5),
        );

        let hover_out = headless.inject_input(
            win,
            InputKind::PointerMove {
                position: center,
                modifiers: Modifiers::empty(),
            },
        );
        assert_eq!(hover_out.cursor, expected_cursor);
        headless.step_window(win, 160.0).expect("hover settle");
        let hover_fill = headless
            .window(win)
            .expect("win")
            .node_motion(sash)
            .fill
            .expect("hover motion fill");
        assert!((hover_fill.alpha() - 0.60).abs() < 0.05);

        let initial_ratio = manager.stage().tree().ratio(split_id).expect("ratio");
        let down_out = headless.inject_input(
            win,
            InputKind::PointerDown {
                position: center,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        assert_eq!(down_out.cursor, expected_cursor);
        assert_eq!(
            headless.window(win).expect("win").pointer_capture(),
            Some(sash)
        );
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager.tick_pending(window, reactive, &registry, &host);
        }
        headless.step_window(win, 120.0).expect("press settle");
        let press_fill = headless
            .window(win)
            .expect("win")
            .node_motion(sash)
            .fill
            .expect("press motion fill");
        assert!((press_fill.alpha() - 1.0).abs() < 0.05);

        let drag_pt = match orientation {
            SplitOrientation::Horizontal => {
                LogicalPoint::new(px(center.x.value() - 120.0), px(center.y.value() + 40.0))
            }
            SplitOrientation::Vertical => {
                LogicalPoint::new(px(center.x.value() + 40.0), px(center.y.value() - 120.0))
            }
        };
        let drag_out = headless.inject_input(
            win,
            InputKind::PointerMove {
                position: drag_pt,
                modifiers: Modifiers::empty(),
            },
        );
        assert_eq!(drag_out.cursor, expected_cursor);
        assert_eq!(
            headless.window(win).expect("win").pointer_capture(),
            Some(sash)
        );
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager.tick_pending(window, reactive, &registry, &host);
        }
        headless.step_window(win, 16.0).expect("drag step");
        assert_ne!(
            manager.stage().tree().ratio(split_id).expect("ratio"),
            initial_ratio
        );
        let drag_fill = headless
            .window(win)
            .expect("win")
            .node_motion(sash)
            .fill
            .expect("drag motion fill");
        assert!((drag_fill.alpha() - 1.0).abs() < 0.05);

        let outside = LogicalPoint::new(px(20.0), px(200.0));
        let up_out = headless.inject_input(
            win,
            InputKind::PointerUp {
                position: outside,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        assert_eq!(up_out.cursor, Cursor::Default);
        assert_eq!(headless.window(win).expect("win").pointer_capture(), None);
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager.tick_pending(window, reactive, &registry, &host);
        }
        headless.step_window(win, 160.0).expect("rest settle");
        let rest_fill = headless
            .window(win)
            .expect("win")
            .node_motion(sash)
            .fill
            .map_or(0.0, |c| c.alpha());
        assert!(rest_fill < 0.05);
    }
}
