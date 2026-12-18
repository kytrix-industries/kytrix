use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use i18n::{catalog::I18n, locale::Locale, translate::Translate};
use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    venue::{CapabilityId, VenueId, VenueRoute},
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use tempfile::tempdir;
use ui::{
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::LayoutStyle,
    theme::{ThemeConfig, ThemeSignal},
};
use widget::{
    async_bridge::{KeyedRpcRunner, StreamScope, WidgetChannel},
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    identity::WidgetId,
    instrument_tabs::{
        InstrumentTabBehavior, InstrumentTabSlot, InstrumentTabs, InstrumentTabsConfig,
        InstrumentTabsOptions, InstrumentTabsWarm,
    },
    pane::{
        tree::SplitPlacement,
        workspace::{StageEnv, WorkspaceManager},
    },
    persistence::{
        FollowGroup, SplitOrientation, TabId, WidgetConfig, WidgetConfigSchemaVersion,
        WorkspaceStore, WorkspacesDocument, load_or_recover,
    },
    registry::WidgetRegistry,
    services::WidgetHost,
};

fn test_translate() -> Translate {
    let yaml = "widget:\n  empty:\n    title: Empty\n    hint: Pick\n  tab:\n    new: New\n  mock:\n    candle: Candlestick\nwindow:\n  pane:\n    select_widget: Select\n";
    let i18n = I18n::from_yaml(yaml, yaml).expect("i18n");
    Translate::new(Arc::new(i18n), Locale::En)
}

fn sel(digit: char) -> InstrumentSelection {
    let raw = format!("listing-id/v1/{}", digit.to_string().repeat(64));
    InstrumentSelection::new(ListingKey::new(
        VenueRoute::new(VenueId::Binance, "perp"),
        raw,
    ))
}

struct WarmTracker {
    active_streams: AtomicUsize,
    warm_hits: AtomicUsize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct WarmCfg;

impl WidgetConfig for WarmCfg {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

#[derive(Clone, Debug, PartialEq)]
struct WarmCandleState {
    candles: Arc<[f32]>,
    candle_width: f32,
}

struct WarmCandleBody {
    streaming: bool,
    tracker: Arc<WarmTracker>,
}

impl InstrumentTabBehavior for WarmCandleBody {
    type TabConfig = WarmCfg;
    type TabWarm = WarmCandleState;

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
        if let Some(warm) = &tab.warm
            && warm.candles.len() == 120
            && (warm.candle_width - 14.0).abs() < 1e-4
        {
            self.tracker.warm_hits.fetch_add(1, Ordering::SeqCst);
        } else if tab.selection.is_some() {
            tab.warm = Some(WarmCandleState {
                candles: Arc::from(vec![67_500.0; 120]),
                candle_width: 14.0,
            });
        }
        if tab.selection.is_some() && !self.streaming {
            self.streaming = true;
            self.tracker.active_streams.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
        if self.streaming {
            self.streaming = false;
            self.tracker.active_streams.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

struct WarmCandleWidget {
    tabs: InstrumentTabs<WarmCfg, WarmCandleState>,
    body: WarmCandleBody,
}

impl WarmCandleWidget {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::Candlesticks);

    fn tabs(&self) -> &InstrumentTabs<WarmCfg, WarmCandleState> {
        &self.tabs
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

    fn activate_tab_by_id(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.activate_tab_by_id(tab_id, &mut self.body, ctx)
    }
}

impl Widget for WarmCandleWidget {
    type Config = InstrumentTabsConfig<WarmCfg>;
    type Warm = InstrumentTabsWarm<WarmCandleState>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.warm_candle"),
        "widget.mock.candle",
        WidgetCategory::Market,
        IconName::Terminal,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = WarmCandleBody {
            streaming: false,
            tracker: ctx.host.service::<WarmTracker>().expect("tracker service"),
        };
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
        Self { tabs, body }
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
fn background_workspace_warm_cache_stops_streams_and_restores_on_frame_one() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Warm Cache Test",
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
    let tracker = Arc::new(WarmTracker {
        active_streams: AtomicUsize::new(0),
        warm_hits: AtomicUsize::new(0),
    });
    host.services.insert(Arc::clone(&tracker));

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WarmCandleWidget>()
        .expect("register");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let mut manager = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        WorkspaceManager::mount(
            window,
            reactive,
            canvas,
            WorkspacesDocument::single_default("WS 1"),
            &registry,
            &host,
            FollowMissingTabPolicy::PreviewSlot,
        )
    };
    let ws1 = manager.active_id().clone();
    let p1 = manager.stage().pane_ids()[0].clone();
    let (t1, t2) = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.set_pane_widget(
            &p1,
            &WidgetId::new_static("test.warm_candle"),
            window,
            reactive,
            &registry,
            &host,
        ));
        let t1 = manager
            .stage()
            .pane_widget_ref::<WarmCandleWidget>(&p1)
            .expect("w")
            .tabs()
            .tab_ids()[0]
            .clone();
        assert_eq!(
            manager
                .stage_mut()
                .with_pane_widget(&p1, window, reactive, &host, |any, ctx| {
                    let w = any.downcast_mut::<WarmCandleWidget>().expect("w");
                    w.replace_tab_selection(&t1, sel('a'), ctx)
                },),
            Some(true)
        );
        let t2 = manager
            .stage_mut()
            .with_pane_widget(&p1, window, reactive, &host, |any, ctx| {
                let w = any.downcast_mut::<WarmCandleWidget>().expect("w");
                w.add_tab(Some(sel('b')), true, ctx)
            })
            .expect("t2");
        (t1, t2)
    };
    assert_eq!(tracker.active_streams.load(Ordering::SeqCst), 1);
    assert_eq!(tracker.warm_hits.load(Ordering::SeqCst), 0);

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        let _ws2 = manager
            .add_workspace(
                SmolStr::new_static("WS 2"),
                window,
                reactive,
                &registry,
                &host,
            )
            .expect("ws2");
    }
    assert_eq!(tracker.active_streams.load(Ordering::SeqCst), 0);
    assert_eq!(manager.warm_cache().cached_workspace_count(), 1);
    assert!(manager.warm_cache().has_workspace(&ws1));

    headless.step_window(win, 16.6).expect("step");
    let steady = headless.step_window(win, 16.6).expect("steady");
    assert!(steady.idle);

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.switch_workspace(&ws1, window, reactive, &registry, &host));
    }
    assert_eq!(tracker.warm_hits.load(Ordering::SeqCst), 1);
    assert_eq!(tracker.active_streams.load(Ordering::SeqCst), 1);
    assert_eq!(
        manager
            .stage()
            .pane_widget_ref::<WarmCandleWidget>(&p1)
            .expect("w")
            .tabs()
            .active_tab_id(),
        Some(t2)
    );
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert_eq!(
            manager
                .stage_mut()
                .with_pane_widget(&p1, window, reactive, &host, |any, ctx| {
                    let w = any.downcast_mut::<WarmCandleWidget>().expect("w");
                    w.activate_tab_by_id(&t1, ctx)
                }),
            Some(true)
        );
    }
    assert_eq!(tracker.warm_hits.load(Ordering::SeqCst), 2);
    assert_eq!(tracker.active_streams.load(Ordering::SeqCst), 1);
}

#[test]
fn causal_channel_keyed_rpcs_and_deadlock_free_stream_scope() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("rt");
    let dispatcher = Dispatcher::new();
    let wake_count = Arc::new(AtomicUsize::new(0));
    let wc = Arc::clone(&wake_count);
    dispatcher.attach_waker(Arc::new(move || {
        wc.fetch_add(1, Ordering::SeqCst);
    }));

    let mut channel: WidgetChannel<&'static str, &'static str, u64> =
        WidgetChannel::new(64, dispatcher.clone());
    let sender = channel.sender();
    rt.block_on(async {
        for i in 0..500_u64 {
            sender.publish_latest("btc", i);
        }
        sender.send_event("snapshot").await.expect("send");
        sender.send_event("ready").await.expect("send");
    });
    assert_eq!(wake_count.load(Ordering::SeqCst), 1);
    let latest = channel.take_latest();
    assert_eq!(latest, vec![("btc", 499)]);
    let events = channel.drain_events();
    assert_eq!(events, vec!["snapshot", "ready"]);

    let old_sender = channel.sender();
    let new_epoch = channel.advance_epoch();
    assert!(new_epoch.get() > old_sender.epoch().get());
    old_sender.try_send_event("stale").expect("enqueue stale");
    assert!(channel.drain_events().is_empty());

    let mut rpcs: KeyedRpcRunner<&'static str, u32> =
        KeyedRpcRunner::new(rt.handle().clone(), dispatcher);
    let _c1 = rpcs.call("chart", |tok| async move {
        tokio::select! {
            () = tok.cancelled() => 0,
            () = tokio::time::sleep(Duration::from_millis(80)) => 1,
        }
    });
    let c2 = rpcs.call("chart", |_| async move { 2 });
    let b1 = rpcs.call("book", |_| async move { 10 });
    let m1 = rpcs.call("mutation", |_| async move { 20 });

    let mut completed = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while completed.len() < 3 && Instant::now() < deadline {
        completed.extend(rpcs.drain());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(completed.len(), 3);
    assert!(
        completed
            .iter()
            .any(|c| c.request_id == c2 && c.result == 2)
    );
    assert!(
        completed
            .iter()
            .any(|c| c.request_id == b1 && c.result == 10)
    );
    assert!(
        completed
            .iter()
            .any(|c| c.request_id == m1 && c.result == 20)
    );

    let cleanup_ran = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cleanup_ran);
    let mut scope: StreamScope<&'static str> = StreamScope::new(rt.handle().clone());
    scope.start_or_replace("kline", |_epoch, token| async move {
        token.cancelled().await;
        flag.store(true, Ordering::SeqCst);
    });
    let start = Instant::now();
    rt.block_on(scope.shutdown());
    assert!(start.elapsed() < Duration::from_millis(200));
    assert!(cleanup_ran.load(Ordering::SeqCst));
}

#[test]
fn workspace_manager_round_trips_through_debounced_workspace_store() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("rt");
    let dir = tempdir().expect("tempdir");
    let ws_path = dir.path().join("workspaces.json");
    let (store, recovery) = WorkspaceStore::open_at(
        ws_path.clone(),
        rt.handle(),
        "Main Desk",
        Duration::from_millis(25),
    )
    .expect("open store");
    assert!(recovery.is_none());
    let store = Rc::new(store);

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Store Roundtrip Test",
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
    host.services.insert(Arc::new(WarmTracker {
        active_streams: AtomicUsize::new(0),
        warm_hits: AtomicUsize::new(0),
    }));
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WarmCandleWidget>()
        .expect("register");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
    let mut manager = WorkspaceManager::mount(
        window,
        reactive,
        canvas,
        store.current(),
        &registry,
        &host,
        FollowMissingTabPolicy::PreviewSlot,
    );
    let store_cb = Rc::clone(&store);
    manager.set_on_save(move |doc| {
        store_cb.schedule_save(doc).expect("schedule");
    });

    let p1 = manager.stage().pane_ids()[0].clone();
    let _p2 = manager
        .split_pane(
            &p1,
            SplitOrientation::Horizontal,
            SplitPlacement::After,
            &mut StageEnv::new(window, reactive, &registry, &host),
        )
        .expect("split");
    assert!(manager.set_pane_widget(
        &p1,
        &WidgetId::new_static("test.warm_candle"),
        window,
        reactive,
        &registry,
        &host,
    ));
    assert!(manager.stage_mut().set_pane_follow_group(
        &p1,
        Some(FollowGroup::GROUP_4),
        window,
        reactive,
        &host,
    ));
    manager.tick_pending(window, reactive, &registry, &host);

    let expected = manager.snapshot_document();
    rt.block_on(store.flush()).expect("flush");
    let reloaded = load_or_recover(&ws_path, "Fallback").expect("reload");
    assert_eq!(reloaded.document, expected);
}
