use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use i18n::{catalog::I18n, locale::Locale, translate::Translate};
use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    venue::{CapabilityId, VenueId, VenueRoute},
};
use proptest::prelude::*;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui::{
    app::LocalLayer,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{CornerRadii, LogicalPoint, LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle},
    theme::{TextRole, ThemeConfig, ThemeSignal, blend_over},
    tree::{NodeId, WindowId},
};
use widget::{
    contract::{DetachMode, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    identity::{SplitId, WidgetId},
    instrument_tabs::{
        InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot, InstrumentTabs,
        InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
    },
    pane::{
        sash_resize::{
            OverlayPhase, PCT_LABELS, SASH_SNAP_ENTER_PX, SASH_SNAP_EXIT_PX, SashDragSession,
            SashSnapStop, percentage_label, ratio_percentages,
        },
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

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.stage_mut().begin_sash_drag(
            h_split,
            LogicalPoint::new(px(800.0), px(400.0)),
            Modifiers::empty(),
            window,
            reactive,
            &host,
        ));
        assert!(manager.stage_mut().update_sash_drag(
            LogicalPoint::new(px(500.0), px(400.0)),
            Modifiers::empty(),
            window,
            reactive,
            &host,
        ));
    }
    assert_ne!(
        manager.stage().tree().ratio(h_split),
        Some(SplitRatio::new(0.68).expect("valid"))
    );
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(
            manager
                .stage_mut()
                .cancel_sash_drag(window, reactive, &host)
        );
    }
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

struct CompactWidget;

impl Widget for CompactWidget {
    type Config = ();
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.compact"),
        "widget.mock.note",
        WidgetCategory::Intelligence,
        IconName::Info,
        WidgetConfigSchemaVersion::V1,
    )
    .with_min_size(60.0, 50.0);

    fn mount(_init: WidgetInit<Self::Config, Self::Warm>, _ctx: &mut WidgetContext<'_>) -> Self {
        Self
    }

    fn config(&self) -> Self::Config {}
}

struct SashTestFixture {
    _rt: tokio::runtime::Runtime,
    headless: HeadlessApp,
    win: WindowId,
    host: WidgetHost,
    registry: WidgetRegistry,
    manager: WorkspaceManager,
}

impl SashTestFixture {
    fn new(size: LogicalSize, scale: ScaleFactor, layout: WorkspaceLayout) -> Self {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let win = headless
            .create_window("Sash Resize E2E", size, scale)
            .expect("win");
        let theme = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
        let translate = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
        let host = WidgetHost::new(
            headless.reactive_mut(),
            rt.handle().clone(),
            Dispatcher::new(),
            theme,
            translate,
        );
        let mut registry = WidgetRegistry::new();
        registry
            .register_widget::<NoteWidget>()
            .expect("register note");
        registry
            .register_widget::<CompactWidget>()
            .expect("register compact");
        let canvas = {
            let th = host.current_theme(headless.reactive());
            let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
            CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
        };
        let ws_id = WorkspaceId::new_static("ws-sash-e2e");
        let doc = WorkspacesDocument {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            entries: vec![WorkspaceEntry {
                id: ws_id.clone(),
                name: SmolStr::new_static("Sash E2E"),
                layout,
            }],
            active: Some(ws_id),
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
        let mut fixture = Self {
            _rt: rt,
            headless,
            win,
            host,
            registry,
            manager,
        };
        fixture.pump_idle();
        fixture
    }

    fn window(&self) -> &ui::app::Window {
        self.headless.window(self.win).expect("win")
    }

    fn step(&mut self, dt_ms: f64) -> ui::app::FrameOutcome {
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

    fn pump_idle(&mut self) {
        for _ in 0..45 {
            let out = self.step(16.6);
            if out.idle && !self.manager.is_animating(self.window()) {
                break;
            }
        }
    }

    fn sash_center(&self, split_id: SplitId) -> LogicalPoint {
        let sash = self.manager.stage().sash_node(split_id).expect("sash");
        self.window()
            .node_geometry(sash)
            .expect("sash geom")
            .world_rect
            .center()
    }

    fn split_slots(&self, split_id: SplitId) -> (NodeId, NodeId, NodeId) {
        let sash = self.manager.stage().sash_node(split_id).expect("sash");
        let container = self.window().parent(sash).expect("container");
        let children = self.window().children(container);
        assert_eq!(children.len(), 3);
        (children[0], children[1], children[2])
    }

    fn pointer_down(&mut self, pos: LogicalPoint, modifiers: Modifiers) {
        self.headless.inject_input(
            self.win,
            InputKind::PointerDown {
                position: pos,
                button: PointerButton::Primary,
                modifiers,
            },
        );
    }

    fn pointer_move(&mut self, pos: LogicalPoint, modifiers: Modifiers) {
        self.headless.inject_input(
            self.win,
            InputKind::PointerMove {
                position: pos,
                modifiers,
            },
        );
    }

    fn pointer_up(&mut self, pos: LogicalPoint, modifiers: Modifiers) {
        self.headless.inject_input(
            self.win,
            InputKind::PointerUp {
                position: pos,
                button: PointerButton::Primary,
                modifiers,
            },
        );
    }

    fn key_event(&mut self, code: KeyCode, state: KeyState, modifiers: Modifiers) {
        self.headless.inject_input(
            self.win,
            InputKind::Key {
                code,
                state,
                modifiers,
                repeat: false,
                text: None,
            },
        );
    }
}

fn three_pane_nested_layout() -> WorkspaceLayout {
    WorkspaceLayout::Split {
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
    }
}

#[test]
fn split_ratio_bps_and_percentages_and_thresholds_and_session() {
    assert_eq!(SplitRatio::from_bps_clamped(0).bps(), 500);
    assert_eq!(SplitRatio::from_bps_clamped(500).bps(), 500);
    assert_eq!(SplitRatio::from_bps_clamped(5000).bps(), 5000);
    assert_eq!(SplitRatio::from_bps_clamped(9500).bps(), 9500);
    assert_eq!(SplitRatio::from_bps_clamped(10000).bps(), 9500);

    for (bps, expected) in [
        (500, (5, 95)),
        (3333, (33, 67)),
        (4949, (49, 51)),
        (4950, (50, 50)),
        (5000, (50, 50)),
        (6667, (67, 33)),
        (9500, (95, 5)),
    ] {
        let (h, t) = ratio_percentages(SplitRatio::from_bps_clamped(bps));
        assert_eq!((h, t), expected);
        assert_eq!(h + t, 100);
        assert_eq!(percentage_label(h), PCT_LABELS[h as usize]);
    }
    assert_eq!(percentage_label(250), "100%");

    let split_id = SplitId::next();
    let make_session = |width: f32, height: f32, orig_bps: u16, mins: (f32, f32), snap: bool| {
        SashDragSession::new(
            split_id,
            SplitOrientation::Horizontal,
            SplitRatio::from_bps_clamped(orig_bps),
            LogicalPoint::new(px(width * 0.5), px(height * 0.5)),
            LogicalSize::new(px(width), px(height)),
            mins,
            snap,
        )
    };

    let wide = make_session(1004.0, 500.0, 5000, (100.0, 100.0), false);
    for &stop in &SashSnapStop::ALL {
        assert_eq!(
            wide.effective_snap_thresholds(stop),
            (SASH_SNAP_ENTER_PX, SASH_SNAP_EXIT_PX)
        );
    }

    let medium = make_session(404.0, 500.0, 5000, (40.0, 40.0), false);
    assert_eq!(
        medium.effective_snap_thresholds(SashSnapStop::Half),
        (SASH_SNAP_ENTER_PX, SASH_SNAP_EXIT_PX)
    );
    let (enter_m, exit_m) = medium.effective_snap_thresholds(SashSnapStop::OneFourth);
    assert!((enter_m - (400.0 * 0.0833 * 0.35)).abs() < 1e-4);
    assert!((exit_m - (400.0 * 0.0833 * 0.48)).abs() < 1e-4);
    assert!(enter_m < SASH_SNAP_ENTER_PX && exit_m < SASH_SNAP_EXIT_PX);

    let narrow = make_session(104.0, 500.0, 5000, (10.0, 10.0), false);
    let (enter_n, exit_n) = narrow.effective_snap_thresholds(SashSnapStop::OneFourth);
    assert!((enter_n - (100.0 * 0.0833 * 0.35)).abs() < 1e-4);
    assert!((exit_n - (100.0 * 0.0833 * 0.48)).abs() < 1e-4);
    assert!(enter_n <= exit_n && exit_n < 8.33 * 0.5);
    let (enter_nh, exit_nh) = narrow.effective_snap_thresholds(SashSnapStop::Half);
    assert!((enter_nh - (100.0 * 0.1667 * 0.35)).abs() < 1e-4);
    assert!((exit_nh - (100.0 * 0.1667 * 0.48)).abs() < 1e-4);
    assert!(exit_nh > exit_n && exit_nh < 16.67 * 0.5);

    let zero = make_session(0.0, 0.0, 5000, (10.0, 10.0), true);
    for &stop in &SashSnapStop::ALL {
        assert_eq!(zero.effective_snap_thresholds(stop), (0.0, 0.0));
    }
    assert_eq!(zero.snapped_stop, None);

    let matched = make_session(1004.0, 500.0, 3338, (100.0, 100.0), true);
    assert_eq!(matched.snapped_stop, Some(SashSnapStop::OneThird));
    let unmatched = make_session(1004.0, 500.0, 3339, (100.0, 100.0), true);
    assert_eq!(unmatched.snapped_stop, None);
    let free_init = make_session(1004.0, 500.0, 5000, (100.0, 100.0), false);
    assert_eq!(free_init.snapped_stop, None);

    let mut session = make_session(1004.0, 500.0, 5000, (300.0, 300.0), false);
    let out_free = session.solve(LogicalPoint::new(px(516.0), px(250.0)), false);
    assert_eq!(out_free.snapped_stop, None);
    assert_eq!(out_free.ratio.bps(), 5140);

    let out_snap_half = session.resolve_for_modifiers(true);
    assert_eq!(out_snap_half.snapped_stop, Some(SashSnapStop::Half));
    assert_eq!(out_snap_half.ratio, SashSnapStop::Half.ratio());

    let out_hold = session.solve(LogicalPoint::new(px(530.0), px(250.0)), true);
    assert_eq!(out_hold.snapped_stop, Some(SashSnapStop::Half));
    let out_exit = session.solve(LogicalPoint::new(px(531.0), px(250.0)), true);
    assert_eq!(out_exit.snapped_stop, None);
    assert_eq!(out_exit.ratio.bps(), 5290);

    let out_skip_min = session.solve(LogicalPoint::new(px(252.0), px(250.0)), true);
    assert_eq!(out_skip_min.snapped_stop, None);
    assert_eq!(out_skip_min.ratio.bps(), 3000);

    let out_reach_third = session.solve(LogicalPoint::new(px(345.3), px(250.0)), true);
    assert_eq!(out_reach_third.snapped_stop, Some(SashSnapStop::OneThird));
    let out_unsnap = session.resolve_for_modifiers(false);
    assert_eq!(out_unsnap.snapped_stop, None);
    assert!(out_unsnap.ratio.bps() != SashSnapStop::OneThird.ratio().bps());

    let (hs, ts) = session.side_sizes(SplitRatio::HALF);
    assert!((hs.width.value() - 500.0).abs() < 1e-3);
    assert!((ts.width.value() - 500.0).abs() < 1e-3);
    assert!((hs.height.value() - 500.0).abs() < 1e-3);

    let vert = SashDragSession::new(
        split_id,
        SplitOrientation::Vertical,
        SplitRatio::HALF,
        LogicalPoint::new(px(200.0), px(400.0)),
        LogicalSize::new(px(400.0), px(804.0)),
        (100.0, 100.0),
        false,
    );
    let (vhs, vts) = vert.side_sizes(SplitRatio::from_bps_clamped(2500));
    assert!((vhs.height.value() - 200.0).abs() < 1e-3);
    assert!((vts.height.value() - 600.0).abs() < 1e-3);
}

proptest! {
    #[test]
    fn sash_snap_hysteresis_and_percentage_invariants(
        bps in 500u16..=9500u16,
        extent in 60.0f32..=4000.0f32,
        head_min_frac in 0.0f32..=0.45f32,
        tail_min_frac in 0.0f32..=0.45f32,
        orig_bps in 500u16..=9500u16,
        deltas in prop::collection::vec(-1.0f32..=1.0f32, 4..16),
        snap_enabled in any::<bool>(),
    ) {
        prop_assert_eq!(SashSnapStop::ALL.len(), 5);
        for i in 0..5 {
            let a = SashSnapStop::ALL[i];
            let b = SashSnapStop::ALL[4 - i];
            prop_assert_eq!(a.ratio().bps() + b.ratio().bps(), 10000);
            prop_assert_eq!(a.min_neighbor_gap_ratio(), b.min_neighbor_gap_ratio());
        }

        let (h, t) = ratio_percentages(SplitRatio::from_bps_clamped(bps));
        prop_assert_eq!(h + t, 100);
        prop_assert_eq!(percentage_label(h), PCT_LABELS[h as usize]);

        let container_size = LogicalSize::new(px(extent + SASH_THICKNESS_PX), px(400.0));
        let head_min = extent * head_min_frac;
        let tail_min = extent * tail_min_frac;
        let start = LogicalPoint::new(px(extent * 0.5), px(200.0));
        let mut session = SashDragSession::new(
            SplitId::next(),
            SplitOrientation::Horizontal,
            SplitRatio::from_bps_clamped(orig_bps),
            start,
            container_size,
            (head_min, tail_min),
            snap_enabled,
        );

        let min_r = (head_min / extent).clamp(0.05, 0.48);
        let max_r = (1.0 - tail_min / extent).clamp(0.52, 0.95);
        let min_bps = SplitRatio::clamped(min_r).bps();
        let max_bps = SplitRatio::clamped(max_r).bps();
        for &stop in &SashSnapStop::ALL {
            let gap_px = extent * stop.min_neighbor_gap_ratio();
            let (enter_px, exit_px) = session.effective_snap_thresholds(stop);
            prop_assert!(enter_px <= exit_px);
            prop_assert!(exit_px < gap_px * 0.5);
        }
        for pair in SashSnapStop::ALL.windows(2) {
            let (_, exit_a) = session.effective_snap_thresholds(pair[0]);
            let (_, exit_b) = session.effective_snap_thresholds(pair[1]);
            let pair_gap_px = (pair[1].ratio().get() - pair[0].ratio().get()) * extent;
            prop_assert!(exit_a + exit_b < pair_gap_px);
        }

        for d in deltas {
            let pos = LogicalPoint::new(px(start.x.value() + d * extent), px(200.0));
            let prev_snapped = session.snapped_stop;
            let raw = (session.original_ratio.get() + d).clamp(min_r, max_r);
            let raw_clamped = SplitRatio::clamped(raw);
            let outcome = session.solve(pos, snap_enabled);
            prop_assert!(outcome.ratio.bps() >= min_bps && outcome.ratio.bps() <= max_bps);
            if !snap_enabled {
                prop_assert_eq!(outcome.snapped_stop, None);
                prop_assert_eq!(outcome.ratio, raw_clamped);
            } else if let Some(stop) = outcome.snapped_stop {
                prop_assert!(stop.ratio().bps() >= min_bps && stop.ratio().bps() <= max_bps);
                prop_assert_eq!(outcome.ratio, stop.ratio());
                let (enter_px, exit_px) = session.effective_snap_thresholds(stop);
                let dist = (raw_clamped.get() - stop.ratio().get()).abs() * extent;
                if prev_snapped == Some(stop) {
                    prop_assert!(dist <= exit_px + 1e-3);
                } else {
                    prop_assert!(dist <= enter_px + 1e-3);
                }
            } else {
                prop_assert_eq!(outcome.ratio, raw_clamped);
                for &stop in &SashSnapStop::ALL {
                    let sb = stop.ratio().bps();
                    if sb >= min_bps && sb <= max_bps {
                        let (enter_px, _) = session.effective_snap_thresholds(stop);
                        let dist = (raw_clamped.get() - stop.ratio().get()).abs() * extent;
                        prop_assert!(dist > enter_px - 1e-3);
                    }
                }
            }
        }
    }
}

#[test]
fn sash_snap_all_five_stops_both_orientations_and_visual_states() {
    let mut fx = SashTestFixture::new(
        LogicalSize::new(px(1200.0), px(800.0)),
        ScaleFactor::ONE,
        three_pane_nested_layout(),
    );
    let splits = fx.manager.stage().tree().split_ids();
    assert_eq!(splits.len(), 2);
    let theme = fx.host.current_theme(fx.headless.reactive());
    let p = theme.palette;
    let nodes = fx.manager.stage().sash_resize_overlay_nodes();

    for (split_id, orientation) in [
        (splits[0], SplitOrientation::Horizontal),
        (splits[1], SplitOrientation::Vertical),
    ] {
        let (head_slot, sash, tail_slot) = fx.split_slots(split_id);
        let container = fx.window().parent(sash).expect("container");
        let container_rect = fx
            .window()
            .node_geometry(container)
            .expect("crect")
            .world_rect;
        let extent = match orientation {
            SplitOrientation::Horizontal => container_rect.size.width.value() - SASH_THICKNESS_PX,
            SplitOrientation::Vertical => container_rect.size.height.value() - SASH_THICKNESS_PX,
        };
        let start = fx.sash_center(split_id);
        let orig_ratio = fx.manager.stage().tree().ratio(split_id).expect("ratio");

        fx.pointer_down(start, Modifiers::SHIFT);
        fx.pump_idle();
        assert_eq!(fx.window().parent(nodes.head_root), Some(head_slot));
        assert_eq!(fx.window().parent(nodes.tail_root), Some(tail_slot));
        assert_eq!(
            fx.window().children(nodes.head_root),
            &[nodes.head_pct_text]
        );
        assert_eq!(
            fx.window().children(nodes.tail_root),
            &[nodes.tail_pct_text]
        );

        let mut snapped_offset_y = None;
        for &stop in &SashSnapStop::ALL {
            let delta = (stop.ratio().get() - orig_ratio.get()) * extent;
            let pos = match orientation {
                SplitOrientation::Horizontal => {
                    LogicalPoint::new(px(start.x.value() + delta), start.y)
                }
                SplitOrientation::Vertical => {
                    LogicalPoint::new(start.x, px(start.y.value() + delta))
                }
            };
            fx.pointer_move(pos, Modifiers::SHIFT);
            fx.step(16.6);

            assert_eq!(
                fx.manager.stage().tree().ratio(split_id),
                Some(stop.ratio())
            );
            let snap = fx.manager.stage().sash_resize_state(fx.window());
            assert_eq!(snap.snapped_stop, Some(stop));
            let (exp_h, exp_t) = ratio_percentages(stop.ratio());
            assert_eq!(snap.head_pct, Some(exp_h));
            assert_eq!(snap.tail_pct, Some(exp_t));

            let w = fx.window();
            assert_eq!(
                w.text(nodes.head_pct_text),
                Some(PCT_LABELS[exp_h as usize])
            );
            assert_eq!(
                w.text(nodes.tail_pct_text),
                Some(PCT_LABELS[exp_t as usize])
            );
            let head_vis = w.visual_style(nodes.head_root).expect("hvis");
            assert_eq!(head_vis.border.color, p.accent.with_opacity(0.82));
            assert_eq!(head_vis.border.width, px(1.5));
            assert_eq!(head_vis.corner_radius, CornerRadii::all(theme.radius.base));
            assert_eq!(
                head_vis.background,
                blend_over(p.accent.with_opacity(0.14), p.scrim.with_opacity(0.38))
            );
            assert_eq!(
                w.text_content(nodes.head_pct_text)
                    .and_then(|c| c.style_override.as_ref())
                    .map(|s| s.color),
                Some(p.accent)
            );
            if stop == SashSnapStop::Half {
                let slot_cy = w
                    .node_geometry(head_slot)
                    .expect("slot geom")
                    .world_rect
                    .center()
                    .y
                    .value();
                let pct_cy = w
                    .node_geometry(nodes.head_pct_text)
                    .expect("pct geom")
                    .world_rect
                    .center()
                    .y
                    .value();
                assert!((pct_cy - slot_cy).abs() <= 0.5);
                snapped_offset_y = Some(pct_cy - slot_cy);
            }
        }

        let free_delta = (0.49 - orig_ratio.get()) * extent;
        let free_pos = match orientation {
            SplitOrientation::Horizontal => {
                LogicalPoint::new(px(start.x.value() + free_delta), start.y)
            }
            SplitOrientation::Vertical => {
                LogicalPoint::new(start.x, px(start.y.value() + free_delta))
            }
        };
        fx.pointer_move(free_pos, Modifiers::empty());
        fx.step(16.6);
        let snap = fx.manager.stage().sash_resize_state(fx.window());
        assert_eq!(snap.snapped_stop, None);
        let w = fx.window();
        let unsnapped_vis = w.visual_style(nodes.head_root).expect("uvis");
        assert_eq!(unsnapped_vis.border.color, p.accent_border);
        assert_eq!(unsnapped_vis.border.width, px(1.0));
        assert_eq!(
            unsnapped_vis.corner_radius,
            CornerRadii::all(theme.radius.base)
        );
        assert_eq!(
            w.text_content(nodes.head_pct_text)
                .and_then(|c| c.style_override.as_ref())
                .map(|s| s.color),
            Some(p.text_primary)
        );
        let unsnapped_slot_cy = w
            .node_geometry(head_slot)
            .expect("slot geom")
            .world_rect
            .center()
            .y
            .value();
        let unsnapped_center_y = w
            .node_geometry(nodes.head_pct_text)
            .expect("pct geom")
            .world_rect
            .center()
            .y
            .value();
        assert!((unsnapped_center_y - unsnapped_slot_cy).abs() <= 0.5);
        let half_offset_y = snapped_offset_y.expect("half offset y");
        assert!((half_offset_y - (unsnapped_center_y - unsnapped_slot_cy)).abs() <= 0.5);

        fx.pointer_up(free_pos, Modifiers::empty());
        fx.pump_idle();
    }
}

#[test]
fn sash_resize_nested_split_covers_entire_subtrees_and_multi_dpi() {
    for scale in [ScaleFactor::ONE, ScaleFactor::new(1.5)] {
        let mut fx = SashTestFixture::new(
            LogicalSize::new(px(1200.0), px(800.0)),
            scale,
            three_pane_nested_layout(),
        );
        let splits = fx.manager.stage().tree().split_ids();
        let outer_split = splits[0];
        let (head_slot, _, tail_slot) = fx.split_slots(outer_split);
        let nodes = fx.manager.stage().sash_resize_overlay_nodes();
        let start = fx.sash_center(outer_split);
        let moved = LogicalPoint::new(px(start.x.value() - 90.0), start.y);

        fx.pointer_down(start, Modifiers::empty());
        fx.pointer_move(moved, Modifiers::empty());
        fx.pump_idle();

        let w = fx.window();
        assert_eq!(w.parent(nodes.head_root), Some(head_slot));
        assert_eq!(w.parent(nodes.tail_root), Some(tail_slot));

        let head_slot_r = w.node_geometry(head_slot).expect("hs").world_rect;
        let head_ov_r = w.node_geometry(nodes.head_root).expect("ho").world_rect;
        let tail_slot_r = w.node_geometry(tail_slot).expect("ts").world_rect;
        let tail_ov_r = w.node_geometry(nodes.tail_root).expect("to").world_rect;
        for (a, b) in [(head_slot_r, head_ov_r), (tail_slot_r, tail_ov_r)] {
            assert!((a.origin.x.value() - b.origin.x.value()).abs() <= 0.5);
            assert!((a.origin.y.value() - b.origin.y.value()).abs() <= 0.5);
            assert!((a.size.width.value() - b.size.width.value()).abs() <= 0.5);
            assert!((a.size.height.value() - b.size.height.value()).abs() <= 0.5);
        }

        let overlay_layer = LocalLayer::Overlay as i32;
        let dom = fx.headless.dump_dom(fx.win);
        let overlay_roots: Vec<NodeId> = dom
            .iter()
            .filter(|n| n.z_index == overlay_layer && n.visible)
            .map(|n| n.id)
            .collect();
        assert_eq!(overlay_roots.len(), 2);
        assert!(overlay_roots.contains(&nodes.head_root));
        assert!(overlay_roots.contains(&nodes.tail_root));

        fx.pointer_up(moved, Modifiers::empty());
        fx.pump_idle();
    }
}

#[test]
fn sash_resize_shift_snap_stationary_toggle_and_bottom_hint_hud() {
    let mut fx = SashTestFixture::new(
        LogicalSize::new(px(1200.0), px(800.0)),
        ScaleFactor::ONE,
        three_pane_nested_layout(),
    );
    let splits = fx.manager.stage().tree().split_ids();
    let outer_split = splits[0];
    let nodes = fx.manager.stage().sash_resize_overlay_nodes();
    let start = fx.sash_center(outer_split);

    let (_, sash, _) = fx.split_slots(outer_split);
    let container = fx.window().parent(sash).expect("container");
    let extent = fx
        .window()
        .node_geometry(container)
        .expect("c")
        .world_rect
        .size
        .width
        .value()
        - SASH_THICKNESS_PX;
    let pt_49 = LogicalPoint::new(px(start.x.value() - 0.01 * extent), start.y);

    fx.pointer_down(start, Modifiers::empty());
    fx.pointer_move(pt_49, Modifiers::empty());
    fx.pump_idle();
    assert_eq!(
        fx.manager.stage().sash_resize_state(fx.window()).head_pct,
        Some(49)
    );
    assert_eq!(
        fx.manager.stage().sash_resize_state(fx.window()).tail_pct,
        Some(51)
    );
    assert_eq!(
        fx.manager
            .stage()
            .sash_resize_state(fx.window())
            .snapped_stop,
        None
    );

    let stage_root = fx.manager.stage().stage_root();
    assert_eq!(fx.window().parent(nodes.hint_wrapper), Some(stage_root));
    let dom = fx.headless.dump_dom(fx.win);
    let hint_dom = dom
        .iter()
        .find(|n| n.id == nodes.hint_wrapper)
        .expect("hint dom");
    assert_eq!(hint_dom.z_index, LocalLayer::Hud as i32);
    let stage_rect = fx
        .window()
        .node_geometry(stage_root)
        .expect("sr")
        .world_rect;
    let pill_rect = fx
        .window()
        .node_geometry(nodes.hint_pill)
        .expect("pr")
        .world_rect;
    assert!((pill_rect.center().x.value() - stage_rect.center().x.value()).abs() <= 1.0);
    assert!(((stage_rect.bottom().value() - pill_rect.bottom().value()) - 12.0).abs() <= 0.5);
    assert_eq!(fx.window().text(nodes.hint_kbd_label), Some("Shift"));
    assert_eq!(
        fx.window().text(nodes.hint_label),
        Some("Hold to snap ratios")
    );

    let near_half = LogicalPoint::new(px(start.x.value() + 14.0), start.y);
    fx.pointer_move(near_half, Modifiers::empty());
    fx.pump_idle();
    assert_eq!(fx.headless.focused_node(fx.win), None);
    assert_ne!(
        fx.manager.stage().tree().ratio(outer_split),
        Some(SplitRatio::HALF)
    );

    fx.key_event(KeyCode::ShiftLeft, KeyState::Down, Modifiers::SHIFT);
    fx.step(16.6);
    assert_eq!(
        fx.manager.stage().tree().ratio(outer_split),
        Some(SplitRatio::HALF)
    );
    assert_eq!(
        fx.manager
            .stage()
            .sash_resize_state(fx.window())
            .snapped_stop,
        Some(SashSnapStop::Half)
    );
    let theme = fx.host.current_theme(fx.headless.reactive());
    assert_eq!(
        fx.window().text(nodes.hint_label),
        Some("Ratio snap active")
    );
    let kbd_vis = fx.window().visual_style(nodes.hint_kbd).expect("kbd vis");
    assert_eq!(kbd_vis.background, theme.palette.accent_soft);
    assert_eq!(kbd_vis.border.width, px(0.0));

    fx.key_event(KeyCode::ShiftLeft, KeyState::Up, Modifiers::empty());
    fx.step(16.6);
    assert_ne!(
        fx.manager.stage().tree().ratio(outer_split),
        Some(SplitRatio::HALF)
    );
    assert_eq!(
        fx.manager
            .stage()
            .sash_resize_state(fx.window())
            .snapped_stop,
        None
    );
    assert_eq!(
        fx.window().text(nodes.hint_label),
        Some("Hold to snap ratios")
    );

    fx.key_event(KeyCode::ShiftRight, KeyState::Down, Modifiers::SHIFT);
    fx.step(16.6);
    assert_eq!(
        fx.manager.stage().tree().ratio(outer_split),
        Some(SplitRatio::HALF)
    );

    {
        let (window, reactive) = fx.headless.window_and_reactive_mut(fx.win).expect("win");
        fx.host.language.set_language(reactive, Locale::ZhCn);
        fx.host.theme.toggle_market_scheme(reactive);
        fx.manager
            .refresh_theme_or_locale(window, reactive, &fx.host);
    }
    fx.step(16.6);
    assert_eq!(
        fx.manager.stage().sash_resize_state(fx.window()).phase,
        OverlayPhase::Active
    );
    assert_eq!(fx.window().text(nodes.hint_label), Some("已开启比例吸附"));

    fx.key_event(KeyCode::ShiftRight, KeyState::Up, Modifiers::empty());
    fx.step(16.6);
    assert_eq!(fx.window().text(nodes.hint_label), Some("按住开启比例吸附"));

    fx.pointer_up(near_half, Modifiers::empty());
    fx.pump_idle();
}

#[test]
fn sash_resize_fade_reduce_motion_cancel_interruption_and_no_double_click_reset() {
    let mut fx = SashTestFixture::new(
        LogicalSize::new(px(1200.0), px(800.0)),
        ScaleFactor::ONE,
        three_pane_nested_layout(),
    );
    let splits = fx.manager.stage().tree().split_ids();
    let outer_split = splits[0];
    let inner_split = splits[1];
    let nodes = fx.manager.stage().sash_resize_overlay_nodes();
    let hidden_park = fx.manager.stage().hidden_park_node();
    let start = fx.sash_center(outer_split);
    let moved = LogicalPoint::new(px(start.x.value() - 120.0), start.y);

    fx.pointer_down(start, Modifiers::empty());
    fx.step(16.6);
    let mid_in = fx.manager.stage().sash_resize_state(fx.window());
    assert_eq!(mid_in.phase, OverlayPhase::Active);
    assert!(mid_in.head_opacity > 0.0 && mid_in.head_opacity < 1.0);
    fx.pump_idle();
    assert!(
        (fx.manager
            .stage()
            .sash_resize_state(fx.window())
            .head_opacity
            - 1.0)
            .abs()
            < 1e-3
    );

    fx.pointer_move(moved, Modifiers::empty());
    fx.step(16.6);
    let moved_ratio = fx.manager.stage().tree().ratio(outer_split).expect("ratio");
    assert_ne!(moved_ratio, SplitRatio::HALF);
    fx.pointer_up(moved, Modifiers::empty());
    fx.step(16.6);
    let fading = fx.manager.stage().sash_resize_state(fx.window());
    assert_eq!(fading.phase, OverlayPhase::FadingOut);
    assert!(fading.head_opacity > 0.0 && fading.head_opacity < 1.0);
    fx.pump_idle();
    let hidden = fx.manager.stage().sash_resize_state(fx.window());
    assert_eq!(hidden.phase, OverlayPhase::Hidden);
    assert_eq!(fx.window().parent(nodes.head_root), Some(hidden_park));
    assert_eq!(fx.window().parent(nodes.tail_root), Some(hidden_park));
    assert_eq!(fx.window().parent(nodes.hint_wrapper), Some(hidden_park));

    let cur_center = fx.sash_center(outer_split);
    fx.pointer_down(cur_center, Modifiers::empty());
    fx.step(16.6);
    fx.pointer_up(cur_center, Modifiers::empty());
    fx.step(16.6);
    fx.pointer_down(cur_center, Modifiers::empty());
    fx.step(16.6);
    fx.pointer_up(cur_center, Modifiers::empty());
    fx.pump_idle();
    assert_eq!(
        fx.manager.stage().tree().ratio(outer_split),
        Some(moved_ratio)
    );

    fx.pointer_down(cur_center, Modifiers::empty());
    fx.pointer_move(
        LogicalPoint::new(px(cur_center.x.value() + 140.0), cur_center.y),
        Modifiers::empty(),
    );
    fx.step(16.6);
    assert_ne!(
        fx.manager.stage().tree().ratio(outer_split),
        Some(moved_ratio)
    );
    fx.key_event(KeyCode::Escape, KeyState::Down, Modifiers::empty());
    fx.step(16.6);
    assert_eq!(
        fx.manager.stage().tree().ratio(outer_split),
        Some(moved_ratio)
    );
    assert_eq!(
        fx.manager.stage().sash_resize_state(fx.window()).phase,
        OverlayPhase::FadingOut
    );
    fx.pump_idle();
    assert_eq!(
        fx.manager.stage().sash_resize_state(fx.window()).phase,
        OverlayPhase::Hidden
    );

    fx.pointer_down(cur_center, Modifiers::empty());
    fx.pointer_move(
        LogicalPoint::new(px(cur_center.x.value() + 140.0), cur_center.y),
        Modifiers::empty(),
    );
    fx.step(16.6);
    fx.headless.inject_input(fx.win, InputKind::PointerCancel);
    fx.step(16.6);
    assert_eq!(
        fx.manager.stage().tree().ratio(outer_split),
        Some(moved_ratio)
    );
    fx.pump_idle();
    assert_eq!(fx.window().parent(nodes.head_root), Some(hidden_park));

    fx.pointer_down(cur_center, Modifiers::empty());
    fx.pump_idle();
    fx.pointer_up(cur_center, Modifiers::empty());
    fx.step(32.0);
    let fade_op = fx
        .manager
        .stage()
        .sash_resize_state(fx.window())
        .head_opacity;
    assert!(fade_op > 0.05 && fade_op < 0.95);
    fx.pointer_down(cur_center, Modifiers::empty());
    fx.step(16.6);
    let interrupted = fx.manager.stage().sash_resize_state(fx.window());
    assert_eq!(interrupted.phase, OverlayPhase::Active);
    assert!(interrupted.head_opacity >= fade_op);
    fx.pointer_up(cur_center, Modifiers::empty());
    fx.step(32.0);
    let inner_center = fx.sash_center(inner_split);
    fx.pointer_down(inner_center, Modifiers::empty());
    fx.step(16.6);
    let other_snap = fx.manager.stage().sash_resize_state(fx.window());
    assert_eq!(other_snap.phase, OverlayPhase::Active);
    assert_eq!(other_snap.split_id, Some(inner_split));
    fx.pointer_up(inner_center, Modifiers::empty());
    fx.pump_idle();

    {
        let (window, reactive) = fx.headless.window_and_reactive_mut(fx.win).expect("win");
        fx.host.theme.set_config(
            reactive,
            ThemeConfig {
                reduce_motion: true,
                ..ThemeConfig::default()
            },
        );
        window.set_reduce_motion(true);
    }
    fx.pointer_down(cur_center, Modifiers::empty());
    fx.step(16.6);
    assert_eq!(
        fx.manager
            .stage()
            .sash_resize_state(fx.window())
            .head_opacity,
        1.0
    );
    fx.pointer_up(cur_center, Modifiers::empty());
    fx.step(16.6);
    assert_eq!(
        fx.manager.stage().sash_resize_state(fx.window()).phase,
        OverlayPhase::Hidden
    );
    assert_eq!(fx.window().parent(nodes.head_root), Some(hidden_park));
    {
        let (window, reactive) = fx.headless.window_and_reactive_mut(fx.win).expect("win");
        fx.host.theme.set_config(reactive, ThemeConfig::default());
        window.set_reduce_motion(false);
    }

    let pane_ids = fx.manager.stage().pane_ids();
    let p_target = pane_ids[0].clone();
    let p_close = pane_ids[2].clone();
    fx.pointer_down(cur_center, Modifiers::empty());
    fx.step(16.6);
    {
        let (window, reactive) = fx.headless.window_and_reactive_mut(fx.win).expect("win");
        assert!(
            fx.manager
                .stage_mut()
                .toggle_maximize(&p_target, window, reactive, &fx.host)
        );
    }
    fx.pump_idle();
    assert_eq!(
        fx.manager.stage().sash_resize_state(fx.window()).phase,
        OverlayPhase::Hidden
    );
    assert_eq!(fx.window().parent(nodes.head_root), Some(hidden_park));
    {
        let (window, reactive) = fx.headless.window_and_reactive_mut(fx.win).expect("win");
        assert!(
            fx.manager
                .stage_mut()
                .toggle_maximize(&p_target, window, reactive, &fx.host)
        );
    }
    fx.pump_idle();

    let cur_center = fx.sash_center(outer_split);
    fx.pointer_down(cur_center, Modifiers::empty());
    fx.step(16.6);
    {
        let (window, reactive) = fx.headless.window_and_reactive_mut(fx.win).expect("win");
        let mut env = StageEnv::new(window, reactive, &fx.registry, &fx.host);
        assert!(fx.manager.stage_mut().open_gallery(&p_target, &mut env));
    }
    fx.pump_idle();
    assert_eq!(
        fx.manager.stage().sash_resize_state(fx.window()).phase,
        OverlayPhase::Hidden
    );
    {
        let (window, reactive) = fx.headless.window_and_reactive_mut(fx.win).expect("win");
        let mut env = StageEnv::new(window, reactive, &fx.registry, &fx.host);
        let mut warm = WorkspaceWarmCache::default();
        assert!(
            fx.manager
                .stage_mut()
                .close_gallery(None, &mut env, &mut warm)
        );
    }
    fx.pump_idle();

    fx.pointer_down(cur_center, Modifiers::empty());
    fx.step(16.6);
    {
        let (window, reactive) = fx.headless.window_and_reactive_mut(fx.win).expect("win");
        let mut env = StageEnv::new(window, reactive, &fx.registry, &fx.host);
        let added = fx
            .manager
            .split_pane(
                &p_target,
                SplitOrientation::Vertical,
                SplitPlacement::After,
                &mut env,
            )
            .expect("split");
        assert!(
            fx.manager
                .close_pane(&added, env.window, env.reactive, env.host)
        );
    }
    fx.pump_idle();
    assert_eq!(fx.window().parent(nodes.head_root), Some(hidden_park));

    let cur_center = fx.sash_center(outer_split);
    fx.pointer_down(cur_center, Modifiers::empty());
    fx.step(16.6);
    fx.pointer_up(cur_center, Modifiers::empty());
    fx.step(16.6);
    {
        let (window, reactive) = fx.headless.window_and_reactive_mut(fx.win).expect("win");
        assert!(fx.manager.close_pane(&p_close, window, reactive, &fx.host));
    }
    fx.pump_idle();
    assert_eq!(
        fx.manager.stage().sash_resize_state(fx.window()).phase,
        OverlayPhase::Hidden
    );
    assert_eq!(fx.window().parent(nodes.head_root), Some(hidden_park));

    let remaining_split = fx.manager.stage().tree().split_ids()[0];
    let rem_center = fx.sash_center(remaining_split);
    fx.pointer_down(rem_center, Modifiers::empty());
    fx.step(16.6);
    {
        let (window, reactive) = fx.headless.window_and_reactive_mut(fx.win).expect("win");
        let mut warm = WorkspaceWarmCache::default();
        let _ = fx
            .manager
            .stage_mut()
            .dehydrate_and_unmount(window, reactive, &fx.host, &mut warm);
    }
}

#[test]
fn sash_resize_compact_typography_fallback_in_narrow_pane() {
    let p_head = PaneSpec::widget("test.compact", None);
    let p_tail = PaneSpec::widget("test.compact", None);
    let layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::HALF,
        head: Box::new(WorkspaceLayout::Pane { pane: p_head }),
        tail: Box::new(WorkspaceLayout::Pane { pane: p_tail }),
    };
    let mut fx = SashTestFixture::new(
        LogicalSize::new(px(600.0), px(400.0)),
        ScaleFactor::ONE,
        layout,
    );
    let split_id = fx.manager.stage().tree().split_ids()[0];
    let nodes = fx.manager.stage().sash_resize_overlay_nodes();
    let start = fx.sash_center(split_id);

    let (head_slot, _, _) = fx.split_slots(split_id);
    fx.pointer_down(start, Modifiers::SHIFT);
    fx.pump_idle();
    let wide_snap = fx.manager.stage().sash_resize_state(fx.window());
    assert!(!wide_snap.head_compact);
    assert_eq!(
        fx.window()
            .text_content(nodes.head_pct_text)
            .and_then(|c| c.style_override.as_ref())
            .map(|s| s.font_size),
        Some(px(32.0))
    );
    let wide_slot_cy = fx
        .window()
        .node_geometry(head_slot)
        .expect("slot")
        .world_rect
        .center()
        .y
        .value();
    let wide_pct_cy = fx
        .window()
        .node_geometry(nodes.head_pct_text)
        .expect("pct")
        .world_rect
        .center()
        .y
        .value();
    assert!((wide_pct_cy - wide_slot_cy).abs() <= 0.5);

    let narrow_pt = LogicalPoint::new(px(80.0), start.y);
    fx.pointer_move(narrow_pt, Modifiers::empty());
    fx.step(16.6);
    let narrow_snap = fx.manager.stage().sash_resize_state(fx.window());
    assert!(narrow_snap.head_compact);
    assert!(!narrow_snap.tail_compact);
    let w = fx.window();
    let theme = fx.host.current_theme(fx.headless.reactive());
    assert_eq!(
        w.text_content(nodes.head_pct_text)
            .and_then(|c| c.style_override.as_ref())
            .map(|s| s.font_size),
        Some(
            theme
                .text_style(TextRole::DisplayKpi, theme.palette.text_primary)
                .font_size
        )
    );
    let narrow_slot_cy = w
        .node_geometry(head_slot)
        .expect("slot")
        .world_rect
        .center()
        .y
        .value();
    let narrow_pct_cy = w
        .node_geometry(nodes.head_pct_text)
        .expect("pct")
        .world_rect
        .center()
        .y
        .value();
    assert!((narrow_pct_cy - narrow_slot_cy).abs() <= 0.5);

    fx.pointer_up(narrow_pt, Modifiers::empty());
    fx.pump_idle();
}
