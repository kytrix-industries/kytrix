use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use i18n::{catalog::I18n, locale::Locale, translate::Translate};
use market_model::{
    instrument::{InstrumentKind, InstrumentSelection, ListingKey},
    venue::{CapabilityId, VenueId, VenueRoute},
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui::{
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::LayoutStyle,
    theme::{Theme, ThemeConfig, ThemeSignal, blend_over, wcag_contrast_ratio},
    tree::NodeId,
};
use widget::{
    contract::{DetachMode, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit},
    descriptor::{
        InstrumentCapabilitySpec, InstrumentKindFilter, InstrumentRole, WidgetCategory,
        WidgetDescriptor,
    },
    follow::{FollowMissingTabPolicy, FollowOutcome, follow_group_colors},
    header::mount_trailing_header,
    identity::WidgetId,
    instrument_tabs::{
        InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot, InstrumentTabs,
        InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
    },
    pane::{
        tree::SplitPlacement,
        workspace::{StageEnv, WorkspaceManager},
    },
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WidgetConfig, WidgetConfigSchemaVersion,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument, load_or_recover,
    },
    registry::WidgetRegistry,
    services::WidgetHost,
    tab_strip::PaneTabStrip,
};

fn test_translate() -> Translate {
    let yaml = "widget:\n  empty:\n    title: Empty\n    hint: Pick\n  tab:\n    new: New\n  mock:\n    candle: Candlestick\n    book: OrderBook\n    perp: PerpStats\n    watch: Watchlist\n    news: News\nwindow:\n  pane:\n    select_widget: Select\n    select_instrument: Select instrument\n    add_tab: Add instrument tab\n    pin_tab: Pin tab\n    close_tab: Close tab\n    close_other_tabs: Close other tabs\n";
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

struct ActiveStreamCounter(AtomicUsize);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct TabCfg {
    sanitized_count: u32,
}

impl WidgetConfig for TabCfg {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct MockCandleBody {
    streaming: bool,
    counter: Option<Arc<ActiveStreamCounter>>,
}

impl InstrumentTabBehavior for MockCandleBody {
    type TabConfig = TabCfg;
    type TabWarm = u64;

    fn sanitize_tab_config(
        &self,
        _selection: &InstrumentSelection,
        config: &mut Self::TabConfig,
        _ctx: &WidgetContext<'_>,
    ) {
        config.sanitized_count += 1;
    }

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
        if tab.selection.is_some() && !self.streaming {
            self.streaming = true;
            if let Some(c) = &self.counter {
                c.0.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
        if self.streaming {
            self.streaming = false;
            if let Some(c) = &self.counter {
                c.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }
}

struct MockCandle {
    tabs: InstrumentTabs<TabCfg, u64>,
    body: MockCandleBody,
}

impl MockCandle {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::Candlesticks);

    fn tabs(&self) -> &InstrumentTabs<TabCfg, u64> {
        &self.tabs
    }

    fn tab_strip(&self) -> &PaneTabStrip {
        self.tabs.strip()
    }

    fn tab_labels(&self, host: &WidgetHost) -> Vec<SmolStr> {
        self.tabs.tab_labels(&self.body, host)
    }

    fn activate_tab_by_id(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.activate_tab_by_id(tab_id, &mut self.body, ctx)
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

    fn pin_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.pin_tab(tab_id, &mut self.body, ctx)
    }

    fn close_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.close_tab(tab_id, &mut self.body, ctx)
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
}

impl Widget for MockCandle {
    type Config = InstrumentTabsConfig<TabCfg>;
    type Warm = InstrumentTabsWarm<u64>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.candle"),
        "widget.mock.candle",
        WidgetCategory::Market,
        IconName::Terminal,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = MockCandleBody {
            streaming: false,
            counter: ctx.host.service::<ActiveStreamCounter>(),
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

    fn active_selection(&self) -> Option<InstrumentSelection> {
        self.tabs.active_selection()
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
        self.tabs.can_accept_merge(probe, &self.body, ctx)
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
        drop_pos: ui::math::LogicalPoint,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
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

struct MockPerpOnlyBody;

impl InstrumentTabBehavior for MockPerpOnlyBody {
    type TabConfig = TabCfg;
    type TabWarm = ();

    fn accepts_instrument(
        &self,
        selection: &InstrumentSelection,
        _capability: InstrumentCapabilitySpec,
        _ctx: &WidgetContext<'_>,
    ) -> bool {
        selection.listing.route.scope.as_str().contains("perp")
    }

    fn activate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

struct MockPerpOnly {
    tabs: InstrumentTabs<TabCfg, ()>,
    body: MockPerpOnlyBody,
}

impl MockPerpOnly {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::OpenInterest)
            .with_kind_filter(InstrumentKindFilter::PerpetualOnly);

    fn tabs(&self) -> &InstrumentTabs<TabCfg, ()> {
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
}

impl Widget for MockPerpOnly {
    type Config = InstrumentTabsConfig<TabCfg>;
    type Warm = InstrumentTabsWarm<()>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.perp_only"),
        "widget.mock.perp",
        WidgetCategory::Derivatives,
        IconName::Sliders,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = MockPerpOnlyBody;
        let tabs = InstrumentTabs::mount(
            init.header_slot,
            init.config,
            init.warm,
            InstrumentTabsOptions {
                widget_id: Self::DESCRIPTOR.id,
                capability: Self::CAPABILITY,
                allow_duplicate_instruments: false,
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

    fn active_selection(&self) -> Option<InstrumentSelection> {
        self.tabs.active_selection()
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

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct WatchCfg {
    entries: Vec<InstrumentSelection>,
}

impl WidgetConfig for WatchCfg {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct MockWatchlist {
    config: WatchCfg,
    follow_received: usize,
}

impl Widget for MockWatchlist {
    type Config = WatchCfg;
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.watchlist"),
        "widget.mock.watch",
        WidgetCategory::Market,
        IconName::Eye,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::PublishOnly(InstrumentCapabilitySpec::new(
        CapabilityId::Tickers,
    )));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, _ctx: &mut WidgetContext<'_>) -> Self {
        let mut config = init.config;
        if config.entries.is_empty() {
            config.entries = vec![sel("perp", 'a'), sel("perp", 'b')];
        }
        Self {
            config,
            follow_received: 0,
        }
    }

    fn on_follow_instrument(
        &mut self,
        _selection: &InstrumentSelection,
        _ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.follow_received += 1;
        FollowOutcome::Ignored
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct NewsCfg;

impl WidgetConfig for NewsCfg {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct MockNews;

impl Widget for MockNews {
    type Config = NewsCfg;
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.news"),
        "widget.mock.news",
        WidgetCategory::Intelligence,
        IconName::Bell,
        WidgetConfigSchemaVersion::V1,
    );

    fn mount(_init: WidgetInit<Self::Config, Self::Warm>, _ctx: &mut WidgetContext<'_>) -> Self {
        Self
    }

    fn config(&self) -> Self::Config {
        NewsCfg
    }
}

#[test]
fn follow_group_contrast_gate_all_nine_groups() {
    let theme = Theme::from_config(ThemeConfig::default());
    let panel_bg = blend_over(theme.palette.glass_panel, theme.palette.canvas);
    for group in FollowGroup::ALL {
        let colors = follow_group_colors(&theme, group);
        let pill_bg = blend_over(colors.background, panel_bg);
        let ratio = wcag_contrast_ratio(colors.foreground, pill_bg);
        assert!(
            ratio >= 4.5,
            "follow group {} failed contrast: {ratio:.2}",
            group.number(),
        );
    }
}

#[test]
fn instrument_kind_filter_matches_all_five_variants() {
    for kind in [
        InstrumentKind::Spot,
        InstrumentKind::Perpetual,
        InstrumentKind::Future,
        InstrumentKind::Option,
        InstrumentKind::Outcome,
    ] {
        assert!(InstrumentKindFilter::All.matches(kind));
        assert_eq!(
            InstrumentKindFilter::SpotOnly.matches(kind),
            kind == InstrumentKind::Spot
        );
        assert_eq!(
            InstrumentKindFilter::PerpetualOnly.matches(kind),
            kind == InstrumentKind::Perpetual
        );
        assert_eq!(
            InstrumentKindFilter::DerivativesOnly.matches(kind),
            matches!(
                kind,
                InstrumentKind::Perpetual | InstrumentKind::Future | InstrumentKind::Option
            )
        );
        assert!(InstrumentKindFilter::Kind(kind).matches(kind));
    }
    assert!(InstrumentKindFilter::Kind(InstrumentKind::Future).matches(InstrumentKind::Future));
    assert!(!InstrumentKindFilter::Kind(InstrumentKind::Future).matches(InstrumentKind::Option));
    assert!(InstrumentKindFilter::Kind(InstrumentKind::Option).matches(InstrumentKind::Option));
    assert!(!InstrumentKindFilter::Kind(InstrumentKind::Option).matches(InstrumentKind::Future));
}

#[test]
fn multi_tab_active_only_and_preview_slot_follow_semantics() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Follow Test",
            LogicalSize::new(px(1280.0), px(800.0)),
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
    let streams = Arc::new(ActiveStreamCounter(AtomicUsize::new(0)));
    host.services.insert(Arc::clone(&streams));

    let mut registry = WidgetRegistry::new();
    registry.register_widget::<MockCandle>().expect("candle");
    registry.register_widget::<MockPerpOnly>().expect("perp");
    registry.register_widget::<MockWatchlist>().expect("watch");
    registry.register_widget::<MockNews>().expect("news");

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
        WorkspacesDocument::single_default("Trading"),
        &registry,
        &host,
        FollowMissingTabPolicy::PreviewSlot,
    );

    let p_candle_a = manager.stage().pane_ids()[0].clone();
    let p_candle_b = manager
        .split_pane(
            &p_candle_a,
            SplitOrientation::Horizontal,
            SplitPlacement::After,
            &mut StageEnv::new(window, reactive, &registry, &host),
        )
        .expect("split b");
    let p_perp = manager
        .split_pane(
            &p_candle_b,
            SplitOrientation::Vertical,
            SplitPlacement::After,
            &mut StageEnv::new(window, reactive, &registry, &host),
        )
        .expect("split perp");
    let p_watch = manager
        .split_pane(
            &p_candle_a,
            SplitOrientation::Vertical,
            SplitPlacement::After,
            &mut StageEnv::new(window, reactive, &registry, &host),
        )
        .expect("split watch");
    let p_news = manager
        .split_pane(
            &p_watch,
            SplitOrientation::Horizontal,
            SplitPlacement::After,
            &mut StageEnv::new(window, reactive, &registry, &host),
        )
        .expect("split news");

    for (pid, wid) in [
        (&p_candle_a, WidgetId::new_static("test.candle")),
        (&p_candle_b, WidgetId::new_static("test.candle")),
        (&p_perp, WidgetId::new_static("test.perp_only")),
        (&p_watch, WidgetId::new_static("test.watchlist")),
        (&p_news, WidgetId::new_static("test.news")),
    ] {
        assert!(manager.set_pane_widget(pid, &wid, window, reactive, &registry, &host));
        assert_eq!(manager.stage().pane_follow_group(pid), None);
    }

    assert!(!manager.stage_mut().set_pane_follow_group(
        &p_news,
        Some(FollowGroup::GROUP_1),
        window,
        reactive,
        &host,
    ));

    let btc = sel("perp", 'a');
    let eth = sel("perp", 'b');
    let sol = sel("perp", 'c');
    let avax = sel("perp", 'd');
    let doge = sel("perp", 'e');
    let link = sel("perp", 'f');
    let btc_spot = sel("spot", '9');

    for pid in [&p_candle_a, &p_candle_b] {
        let initial_tab = manager
            .stage()
            .pane_widget_ref::<MockCandle>(pid)
            .expect("candle")
            .tabs()
            .tab_ids()[0]
            .clone();
        assert_eq!(
            manager
                .stage_mut()
                .with_pane_widget(pid, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<MockCandle>()
                        .expect("candle")
                        .replace_tab_selection(&initial_tab, btc.clone(), ctx)
                }),
            Some(true)
        );
    }
    {
        let initial_tab = manager
            .stage()
            .pane_widget_ref::<MockPerpOnly>(&p_perp)
            .expect("perp")
            .tabs()
            .tab_ids()[0]
            .clone();
        assert_eq!(
            manager
                .stage_mut()
                .with_pane_widget(&p_perp, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<MockPerpOnly>()
                        .expect("perp")
                        .replace_tab_selection(&initial_tab, btc.clone(), ctx)
                }),
            Some(true)
        );
    }
    let a_eth_tab = manager
        .stage_mut()
        .with_pane_widget(&p_candle_a, window, reactive, &host, |any, ctx| {
            any.downcast_mut::<MockCandle>()
                .expect("candle")
                .add_tab(Some(eth.clone()), true, ctx)
        })
        .expect("a eth");
    let b_btc_tab = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_candle_b)
        .expect("b")
        .tabs()
        .tab_ids()[0]
        .clone();
    let _b_eth_tab = manager
        .stage_mut()
        .with_pane_widget(&p_candle_b, window, reactive, &host, |any, ctx| {
            any.downcast_mut::<MockCandle>()
                .expect("candle")
                .add_tab(Some(eth.clone()), true, ctx)
        })
        .expect("b eth");
    assert_eq!(
        manager
            .stage_mut()
            .with_pane_widget(&p_candle_b, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<MockCandle>()
                    .expect("candle")
                    .activate_tab_by_id(&b_btc_tab, ctx)
            }),
        Some(true)
    );
    assert_eq!(streams.0.load(Ordering::SeqCst), 2);

    for pid in [&p_candle_a, &p_candle_b, &p_perp, &p_watch] {
        assert!(manager.stage_mut().set_pane_follow_group(
            pid,
            Some(FollowGroup::GROUP_1),
            window,
            reactive,
            &host,
        ));
    }

    let a_btc_tab = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_candle_a)
        .expect("a")
        .tabs()
        .tab_ids()[0]
        .clone();
    assert_eq!(
        manager
            .stage_mut()
            .with_pane_widget(&p_candle_a, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<MockCandle>()
                    .expect("candle")
                    .activate_tab_by_id(&a_btc_tab, ctx)
            }),
        Some(true)
    );
    assert_eq!(
        manager
            .stage_mut()
            .with_pane_widget(&p_candle_a, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<MockCandle>()
                    .expect("candle")
                    .activate_tab_by_id(&a_eth_tab, ctx)
            }),
        Some(true)
    );

    {
        let b_tabs = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_candle_b)
            .expect("b")
            .tabs();
        assert_eq!(b_tabs.tab_count(), 2);
        assert_eq!(b_tabs.active_selection(), Some(eth.clone()));
    }
    assert_eq!(streams.0.load(Ordering::SeqCst), 2);

    let wl = manager
        .stage()
        .pane_widget_ref::<MockWatchlist>(&p_watch)
        .expect("watch list");
    assert_eq!(wl.follow_received, 0);
    assert_eq!(wl.config.entries.len(), 2);

    let _a_sol_tab = manager
        .stage_mut()
        .with_pane_widget(&p_candle_a, window, reactive, &host, |any, ctx| {
            any.downcast_mut::<MockCandle>()
                .expect("candle")
                .add_tab(Some(sol.clone()), true, ctx)
        })
        .expect("a sol");
    {
        let b_tabs = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_candle_b)
            .expect("b")
            .tabs();
        assert_eq!(b_tabs.tab_count(), 3);
        let preview = b_tabs.active_tab().expect("active preview");
        assert_eq!(preview.selection, Some(sol.clone()));
        assert!(!preview.pinned);
    }

    for next_sym in [&avax, &doge] {
        manager
            .stage_mut()
            .with_pane_widget(&p_watch, window, reactive, &host, |_w, ctx| {
                ctx.publish_follow(next_sym.clone());
            });
    }
    let doge_tab_id = {
        let b_tabs = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_candle_b)
            .expect("b")
            .tabs();
        assert_eq!(b_tabs.tab_count(), 3);
        let doge_tab = b_tabs.active_tab().expect("doge tab");
        assert_eq!(doge_tab.selection, Some(doge.clone()));
        assert!(!doge_tab.pinned);
        doge_tab.id.clone()
    };

    assert_eq!(
        manager
            .stage_mut()
            .with_pane_widget(&p_candle_b, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<MockCandle>()
                    .expect("candle")
                    .pin_tab(&doge_tab_id, ctx)
            }),
        Some(true)
    );
    manager
        .stage_mut()
        .with_pane_widget(&p_watch, window, reactive, &host, |_w, ctx| {
            ctx.publish_follow(link.clone());
        });
    {
        let b_tabs = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_candle_b)
            .expect("b")
            .tabs();
        assert_eq!(b_tabs.tab_count(), 4);
        assert!(
            b_tabs
                .tabs()
                .iter()
                .any(|t| t.selection == Some(doge.clone()) && t.pinned)
        );
        let active = b_tabs.active_tab().expect("active link");
        assert_eq!(active.selection, Some(link.clone()));
        assert!(!active.pinned);
    }

    let perp_before_spot = manager
        .stage()
        .pane_widget_ref::<MockPerpOnly>(&p_perp)
        .expect("perp")
        .tabs()
        .config();
    manager
        .stage_mut()
        .with_pane_widget(&p_watch, window, reactive, &host, |_w, ctx| {
            ctx.publish_follow(btc_spot.clone());
        });
    let perp_after_spot = manager
        .stage()
        .pane_widget_ref::<MockPerpOnly>(&p_perp)
        .expect("perp")
        .tabs()
        .config();
    assert_eq!(perp_before_spot, perp_after_spot);

    let b_before_blank = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_candle_b)
        .expect("b")
        .tabs()
        .config();
    let _blank =
        manager
            .stage_mut()
            .with_pane_widget(&p_candle_a, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<MockCandle>()
                    .expect("candle")
                    .add_tab(None, true, ctx)
            });
    let b_after_blank = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_candle_b)
        .expect("b")
        .tabs()
        .config();
    assert_eq!(b_before_blank, b_after_blank);

    let wl_final = manager
        .stage()
        .pane_widget_ref::<MockWatchlist>(&p_watch)
        .expect("watch");
    assert_eq!(wl_final.config.entries.len(), 2);
}

#[test]
fn follow_groups_are_strictly_scoped_to_their_own_workspace() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Workspace Scope Test",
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
    registry.register_widget::<MockCandle>().expect("candle");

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
        WorkspacesDocument::single_default("WS 1"),
        &registry,
        &host,
        FollowMissingTabPolicy::PreviewSlot,
    );
    let ws1 = manager.active_id().clone();
    let p1 = manager.stage().pane_ids()[0].clone();
    let cid = WidgetId::new_static("test.candle");
    assert!(manager.set_pane_widget(&p1, &cid, window, reactive, &registry, &host));
    let t1 = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p1)
        .expect("w")
        .tabs()
        .tab_ids()[0]
        .clone();
    let btc = sel("perp", 'a');
    let sol = sel("perp", 'c');
    assert_eq!(
        manager
            .stage_mut()
            .with_pane_widget(&p1, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<MockCandle>()
                    .expect("w")
                    .replace_tab_selection(&t1, btc.clone(), ctx)
            }),
        Some(true)
    );
    assert!(manager.stage_mut().set_pane_follow_group(
        &p1,
        Some(FollowGroup::GROUP_1),
        window,
        reactive,
        &host,
    ));

    let _ws2 = manager
        .add_workspace(
            SmolStr::new_static("WS 2"),
            window,
            reactive,
            &registry,
            &host,
        )
        .expect("ws2");
    let p2 = manager.stage().pane_ids()[0].clone();
    assert!(manager.set_pane_widget(&p2, &cid, window, reactive, &registry, &host));
    assert!(manager.stage_mut().set_pane_follow_group(
        &p2,
        Some(FollowGroup::GROUP_1),
        window,
        reactive,
        &host,
    ));
    let t2 = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p2)
        .expect("w")
        .tabs()
        .tab_ids()[0]
        .clone();
    assert_eq!(
        manager
            .stage_mut()
            .with_pane_widget(&p2, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<MockCandle>()
                    .expect("w")
                    .replace_tab_selection(&t2, sol.clone(), ctx)
            }),
        Some(true)
    );
    assert_eq!(
        manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1),
        Some(&sol)
    );

    assert!(manager.switch_workspace(&ws1, window, reactive, &registry, &host));
    let p1_sel = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p1)
        .expect("p1")
        .tabs()
        .tabs()[0]
        .selection
        .clone();
    assert_eq!(p1_sel, Some(btc.clone()));
    assert_eq!(
        manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1),
        Some(&btc)
    );
}

#[test]
fn follow_button_left_placement_icons_coloring_zero_layout_switch_and_popover() {
    use ui::{
        event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
        math::LogicalPoint,
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Follow Chrome Test",
            LogicalSize::new(px(1200.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
    let store = i18n_locales::catalog::embedded();
    let host = WidgetHost::new(
        headless.reactive_mut(),
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        Translate::new(store, Locale::En),
    );
    let mut registry = WidgetRegistry::new();
    registry.register_widget::<MockCandle>().expect("candle");
    registry.register_widget::<MockNews>().expect("news");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::HALF,
        head: Box::new(WorkspaceLayout::Pane {
            pane: PaneSpec {
                id: PaneId::new_static("p-follow"),
                content: PaneContentSpec::Widget {
                    widget_id: SmolStr::new_static("test.candle"),
                    config: None,
                },
                follow_group: None,
            },
        }),
        tail: Box::new(WorkspaceLayout::Pane {
            pane: PaneSpec {
                id: PaneId::new_static("p-news"),
                content: PaneContentSpec::Widget {
                    widget_id: SmolStr::new_static("test.news"),
                    config: None,
                },
                follow_group: None,
            },
        }),
    };
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        entries: vec![WorkspaceEntry {
            id: WorkspaceId::new_static("ws-follow"),
            name: SmolStr::new_static("Follow"),
            layout,
        }],
        active: Some(WorkspaceId::new_static("ws-follow")),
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

    let p_follow = PaneId::new_static("p-follow");
    let p_news = PaneId::new_static("p-news");
    let follow_nodes = manager
        .stage()
        .pane_chrome_nodes(&p_follow)
        .expect("follow nodes");
    let news_nodes = manager
        .stage()
        .pane_chrome_nodes(&p_news)
        .expect("news nodes");

    {
        let w = headless.window(win).expect("win");
        let cur_theme = host.current_theme(headless.reactive());
        assert!(
            w.layout_style(news_nodes.follow_button)
                .expect("news ls")
                .is_display_none()
        );
        assert!(
            !w.layout_style(follow_nodes.follow_button)
                .expect("follow ls")
                .is_display_none()
        );
        let drag_r = w
            .node_geometry(follow_nodes.drag_handle)
            .expect("drag")
            .world_rect;
        let follow_r = w
            .node_geometry(follow_nodes.follow_button)
            .expect("follow")
            .world_rect;
        let header_r = w
            .node_geometry(follow_nodes.header_slot)
            .expect("header")
            .world_rect;
        assert!(drag_r.origin.x.0 + drag_r.size.width.0 <= follow_r.origin.x.0 + 0.5);
        assert!(follow_r.origin.x.0 + follow_r.size.width.0 <= header_r.origin.x.0 + 0.5);

        let vis = w.visual_style(follow_nodes.follow_button).expect("vis");
        assert!(vis.background.is_transparent());
        assert_eq!(vis.border.width.0, 0.0);
        assert_eq!(
            w.tooltip(follow_nodes.follow_button),
            Some("Follow Group None")
        );
        let ic = w.image_content(follow_nodes.follow_icon).expect("ic");
        assert_eq!(ic.resource_id, IconName::SquareLogo.resource_id());
        assert_eq!(ic.tint, cur_theme.palette.text_muted);
    }

    let expected_icons = [
        IconName::NumberSquareOne,
        IconName::NumberSquareTwo,
        IconName::NumberSquareThree,
        IconName::NumberSquareFour,
        IconName::NumberSquareFive,
        IconName::NumberSquareSix,
        IconName::NumberSquareSeven,
        IconName::NumberSquareEight,
        IconName::NumberSquareNine,
    ];
    for (idx, group) in FollowGroup::ALL.iter().copied().enumerate() {
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            assert!(manager.stage_mut().set_pane_follow_group(
                &p_follow,
                Some(group),
                window,
                reactive,
                &host,
            ));
        }
        let outcome = headless.step_window(win, 16.0).expect("step");
        assert_eq!(outcome.layout_report.roots_computed, 0);
        assert_eq!(outcome.layout_report.nodes_snapped, 0);
        assert_eq!(
            manager.stage().pane_chrome_nodes(&p_follow),
            Some(follow_nodes)
        );
        let cur_theme = host.current_theme(headless.reactive());
        let w = headless.window(win).expect("win");
        let ic = w.image_content(follow_nodes.follow_icon).expect("ic");
        assert_eq!(ic.resource_id, expected_icons[idx].resource_id());
        assert_eq!(ic.tint, follow_group_colors(&cur_theme, group).foreground);
        assert_eq!(
            w.tooltip(follow_nodes.follow_button),
            Some(format!("Follow Group {}", group.number()).as_str())
        );
        let fvis = w.visual_style(follow_nodes.follow_button).expect("vis");
        assert!(fvis.background.is_transparent());
        assert_eq!(fvis.border.width.0, 0.0);
    }

    let click_at =
        |headless: &mut HeadlessApp, manager: &mut WorkspaceManager, pt: LogicalPoint| {
            headless.inject_input(
                win,
                InputKind::PointerDown {
                    position: pt,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            headless.inject_input(
                win,
                InputKind::PointerUp {
                    position: pt,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            {
                let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
                manager.tick_pending(window, reactive, &registry, &host);
            }
            headless.step_window(win, 16.0).expect("step");
            {
                let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
                manager.tick_pending(window, reactive, &registry, &host);
            }
            headless.step_window(win, 16.0).expect("step");
        };

    let follow_pt = headless
        .window(win)
        .expect("win")
        .node_geometry(follow_nodes.follow_button)
        .expect("fb")
        .world_rect
        .center();
    click_at(&mut headless, &mut manager, follow_pt);
    let pop_root = manager
        .stage()
        .active_popover_root()
        .expect("follow picker open");
    {
        let w = headless.window(win).expect("win");
        let fvis = w.visual_style(follow_nodes.follow_button).expect("vis");
        assert!(fvis.background.is_transparent());
        assert_eq!(fvis.border.width.0, 0.0);
        assert_eq!(w.active_tooltip(), None);
        let add_btn = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_follow)
            .expect("candle")
            .tab_strip()
            .add_button_node();
        let add_vis = w.visual_style(add_btn).expect("add vis");
        assert!(add_vis.background.is_transparent());
        assert_eq!(add_vis.border.width.0, 0.0);
        assert_eq!(w.tooltip(add_btn), Some("Add instrument tab"));
    }
    let cur_theme = host.current_theme(headless.reactive());
    let (none_pt, btn_rect, pop_rect) = {
        let w = headless.window(win).expect("win");
        let children = w.children(pop_root);
        assert_eq!(children.len(), 5);
        let none_row = children[1];
        let none_ic = w.children(none_row)[0];
        assert_eq!(
            w.image_content(none_ic).expect("none ic").resource_id,
            IconName::SquareLogo.resource_id()
        );
        for (row_idx, &row) in children[2..].iter().enumerate() {
            let tiles = w.children(row);
            assert_eq!(tiles.len(), 3);
            for (col_idx, &tile) in tiles.iter().enumerate() {
                let g_idx = row_idx * 3 + col_idx;
                let tile_ic = w.children(tile)[0];
                let ic = w.image_content(tile_ic).expect("tile ic");
                assert_eq!(ic.resource_id, expected_icons[g_idx].resource_id());
                assert_eq!(
                    ic.tint,
                    follow_group_colors(&cur_theme, FollowGroup::ALL[g_idx]).foreground
                );
            }
        }
        (
            w.node_geometry(none_row).expect("none").world_rect.center(),
            w.node_geometry(follow_nodes.follow_button)
                .expect("btn")
                .world_rect,
            w.node_geometry(pop_root).expect("pop").world_rect,
        )
    };
    assert!((pop_rect.origin.x.0 - btn_rect.origin.x.0).abs() <= 2.0);
    assert!(pop_rect.origin.y.0 >= btn_rect.origin.y.0 + btn_rect.size.height.0);

    click_at(&mut headless, &mut manager, none_pt);
    assert_eq!(manager.stage().active_popover_root(), None);
    assert_eq!(manager.stage().pane_follow_group(&p_follow), None);
    assert_eq!(
        headless
            .window(win)
            .expect("win")
            .image_content(follow_nodes.follow_icon)
            .expect("ic")
            .resource_id,
        IconName::SquareLogo.resource_id()
    );

    click_at(&mut headless, &mut manager, follow_pt);
    assert!(manager.stage().active_popover_root().is_some());
    let split_pt = headless
        .window(win)
        .expect("win")
        .node_geometry(follow_nodes.split_button)
        .expect("sb")
        .world_rect
        .center();
    click_at(&mut headless, &mut manager, split_pt);
    assert_eq!(
        manager.stage().active_popover_root(),
        None,
        "first outside click must dismiss follow picker and swallow click"
    );
    click_at(&mut headless, &mut manager, split_pt);
    let split_pop = manager
        .stage()
        .active_popover_root()
        .expect("second click opens split menu");
    assert_eq!(
        headless.window(win).expect("win").children(split_pop).len(),
        4
    );
    headless.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::Escape,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    );
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager.tick_pending(window, reactive, &registry, &host);
    }
    headless.step_window(win, 16.0).expect("step");
    assert_eq!(manager.stage().active_popover_root(), None);
}

#[test]
fn tab_strip_brand_icons_tinting_active_coins_button_max_width_and_catalog_sync() {
    use parking_lot::Mutex;
    use ui::{
        event::{InputKind, Modifiers, PointerButton},
        math::LogicalPoint,
        resources::ResourceId,
    };
    use widget::{
        headless::assertions::{
            assert_contained_within, assert_no_visible_text_overlap, assert_non_zero_area,
        },
        pane::chrome::venue_brand_icon,
        services::{InstrumentPickerPurpose, InstrumentPickerRequest, PickerHandle},
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "tab-strip-audit",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let dispatcher = Dispatcher::new();
    let mut registry = WidgetRegistry::new();
    registry.register_widget::<MockCandle>().expect("candle");

    let (host, root) = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        let theme = ThemeSignal::new(reactive, ThemeConfig::default());
        let h = WidgetHost::new(
            reactive,
            rt.handle().clone(),
            dispatcher,
            theme,
            test_translate(),
        );
        let cur_theme = h.current_theme(reactive);
        let mut ctx = UiContext::new(window, cur_theme);
        let canvas = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        (h, canvas)
    };

    let picked_requests: Arc<Mutex<Vec<InstrumentPickerRequest>>> =
        Arc::new(Mutex::new(Vec::new()));
    let next_selection: Arc<Mutex<Option<InstrumentSelection>>> = Arc::new(Mutex::new(None));
    let req_log = Arc::clone(&picked_requests);
    let next_sel = Arc::clone(&next_selection);
    host.set_instrument_picker(move |req, cb| {
        req_log.lock().push(req);
        if let Some(chosen) = next_sel.lock().take() {
            cb(chosen);
        }
        PickerHandle::noop()
    });

    let p_id = PaneId::new_static("p-tabs");
    let t_binance = TabId::new_static("t-bin");
    let t_okx = TabId::new_static("t-okx");
    let t_hl = TabId::new_static("t-hl");
    let t_lb = TabId::new_static("t-lb");
    let t_poly = TabId::new_static("t-poly");
    let t_empty = TabId::new_static("t-empty");

    let sel_binance = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, "usd-m-perp"),
        "BTC/USDT:USDT",
    ));
    let sel_okx = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Okx, "swap"),
        "BTC/USD:BTC",
    ));
    let sel_hl = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, "core-perp"),
        "BTC/USDC:USDC",
    ));
    let sel_lb = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Longbridge, "us"),
        "AAPL/USD",
    ));
    let sel_poly = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Polymarket, "predict"),
        "Will Bitcoin exceed $250,000 before December 31 2026? (Yes)",
    ));

    let tabs_cfg = InstrumentTabsConfig {
        tabs: vec![
            InstrumentTabEntry {
                id: t_binance,
                selection: Some(sel_binance),
                pinned: true,
                config: TabCfg::default(),
            },
            InstrumentTabEntry {
                id: t_okx,
                selection: Some(sel_okx),
                pinned: true,
                config: TabCfg::default(),
            },
            InstrumentTabEntry {
                id: t_hl.clone(),
                selection: Some(sel_hl.clone()),
                pinned: false,
                config: TabCfg::default(),
            },
            InstrumentTabEntry {
                id: t_lb,
                selection: Some(sel_lb),
                pinned: true,
                config: TabCfg::default(),
            },
            InstrumentTabEntry {
                id: t_poly.clone(),
                selection: Some(sel_poly),
                pinned: true,
                config: TabCfg::default(),
            },
            InstrumentTabEntry {
                id: t_empty.clone(),
                selection: None,
                pinned: true,
                config: TabCfg::default(),
            },
        ],
        active_tab: 0,
    };
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(WorkspaceId::new_static("ws-tabs")),
        entries: vec![WorkspaceEntry {
            id: WorkspaceId::new_static("ws-tabs"),
            name: SmolStr::new_static("Tabs"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: p_id.clone(),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("test.candle"),
                        config: Some(VersionedWidgetConfig::encode(&tabs_cfg).expect("cfg")),
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };

    let mut manager = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        WorkspaceManager::mount(
            window,
            reactive,
            root,
            doc,
            &registry,
            &host,
            FollowMissingTabPolicy::PreviewSlot,
        )
    };
    headless.step_window(win, 16.0).expect("step");

    let collect_descendant_images = |window: &ui::app::Window,
                                     root_node: NodeId|
     -> Vec<(NodeId, ResourceId, ui::color::Color)> {
        let mut out = Vec::new();
        let mut stack = vec![root_node];
        while let Some(node) = stack.pop() {
            if let Some(img) = window.image_content(node) {
                out.push((node, img.resource_id, img.tint));
            }
            for &ch in window.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        out
    };

    let find_button_by_icon =
        |window: &ui::app::Window, pill: NodeId, icon: IconName| -> Option<NodeId> {
            let mut stack = vec![pill];
            while let Some(node) = stack.pop() {
                if window
                    .layout_style(node)
                    .is_some_and(|ls| ls.is_display_none())
                {
                    continue;
                }
                if let Some(img) = window.image_content(node)
                    && img.resource_id == icon.resource_id()
                {
                    return window.parent(node);
                }
                for &ch in window.children(node).iter().rev() {
                    stack.push(ch);
                }
            }
            None
        };

    let click_at =
        |headless: &mut HeadlessApp, manager: &mut WorkspaceManager, pt: LogicalPoint| {
            headless.inject_input(
                win,
                InputKind::PointerMove {
                    position: pt,
                    modifiers: Modifiers::empty(),
                },
            );
            headless.inject_input(
                win,
                InputKind::PointerDown {
                    position: pt,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            headless.inject_input(
                win,
                InputKind::PointerUp {
                    position: pt,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            for _ in 0..2 {
                {
                    let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
                    manager.tick_pending(window, reactive, &registry, &host);
                }
                headless.step_window(win, 16.0).expect("step");
            }
        };

    let theme = {
        let (_, reactive) = headless.window_and_reactive_mut(win).expect("win");
        host.current_theme(reactive)
    };
    let tabs_row = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_id)
        .expect("w")
        .tab_strip()
        .tabs_row();
    let expected_venues = [
        Some(VenueId::Binance),
        Some(VenueId::Okx),
        Some(VenueId::Hyperliquid),
        Some(VenueId::Longbridge),
        Some(VenueId::Polymarket),
        None,
    ];
    let expected_fg = [
        theme.palette.text_primary,
        theme.palette.text_muted,
        theme.palette.accent.with_opacity(0.75),
        theme.palette.text_muted,
        theme.palette.text_muted,
        theme.palette.text_muted,
    ];

    {
        let w = headless.window(win).expect("win");
        let row_rect = w.node_geometry(tabs_row).expect("tabs_row rect").world_rect;
        assert!((row_rect.size.height.0 - 31.0).abs() <= 0.5);
        let children = w.children(tabs_row);
        assert_eq!(children.len(), 6);
        for (idx, &pill) in children.iter().enumerate() {
            let pill_rect = w.node_geometry(pill).expect("pill rect").world_rect;
            assert!((pill_rect.size.height.0 - 31.0).abs() <= 0.5);
            assert!(
                ((pill_rect.origin.y.0 + pill_rect.size.height.0)
                    - (row_rect.origin.y.0 + row_rect.size.height.0))
                    .abs()
                    <= 0.5
            );
            let ind = *w.children(pill).last().expect("tab underline indicator");
            let ind_rect = w.node_geometry(ind).expect("ind rect").world_rect;
            assert!((ind_rect.size.height.0 - 2.0).abs() <= 0.5);
            assert!(
                ((ind_rect.origin.y.0 + ind_rect.size.height.0)
                    - (pill_rect.origin.y.0 + pill_rect.size.height.0))
                    .abs()
                    <= 0.5
            );
            let imgs = collect_descendant_images(w, pill);
            let coins_btn = find_button_by_icon(w, pill, IconName::Coins);
            let close_btn = find_button_by_icon(w, pill, IconName::Close).expect("close btn");
            if idx == 0 {
                let pick = coins_btn.expect("active tab must show coins button");
                assert_eq!(w.tooltip(pick), Some("Select instrument"));
                let pick_rect = w.node_geometry(pick).expect("pick rect").world_rect;
                let close_rect = w.node_geometry(close_btn).expect("close rect").world_rect;
                assert!(
                    pick_rect.origin.x.0 + pick_rect.size.width.0 <= close_rect.origin.x.0 + 0.5,
                    "coins button must sit to the left of close button"
                );
                assert_non_zero_area(w, pick);
                assert_contained_within(w, pick, pill, 1.0);
            } else {
                assert_eq!(
                    coins_btn, None,
                    "inactive tab {idx} must not render coins button"
                );
            }
            if let Some(venue) = expected_venues[idx] {
                let brand_id = venue_brand_icon(venue).resource_id();
                let brand_img = imgs
                    .iter()
                    .find(|(_, rid, _)| *rid == brand_id)
                    .expect("venue brand icon");
                assert_eq!(brand_img.2, expected_fg[idx]);
                assert_non_zero_area(w, brand_img.0);
                assert_contained_within(w, brand_img.0, pill, 1.0);
            } else {
                for v in VenueId::ALL {
                    let bid = venue_brand_icon(v).resource_id();
                    assert!(
                        imgs.iter().all(|(_, rid, _)| *rid != bid),
                        "empty tab must not render venue brand icon"
                    );
                }
            }
            let pill_rect = w.node_geometry(pill).expect("pill rect").world_rect;
            assert!(
                pill_rect.size.width.0 <= 180.5,
                "tab width must respect 180px cap, got {}",
                pill_rect.size.width.0
            );
            assert_non_zero_area(w, close_btn);
            assert_contained_within(w, close_btn, pill, 1.0);
        }
        assert_no_visible_text_overlap(w);
    }

    let labels_before_load = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_id)
        .expect("w")
        .tab_labels(&host);
    assert_eq!(
        labels_before_load,
        vec![
            "BTC/USDT:USDT",
            "BTC/USD:BTC",
            "BTC/USDC:USDC",
            "AAPL/USD",
            "Will Bitcoin exceed $250,000 before December 31 2026? (Yes)",
            "New",
        ]
    );

    let nodes_before_noop_bump: Vec<NodeId> = headless
        .window(win)
        .expect("win")
        .children(tabs_row)
        .to_vec();
    host.catalog.bump();
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager.tick_pending(window, reactive, &registry, &host);
    }
    headless.step_window(win, 16.0).expect("step");
    let nodes_after_noop_bump: Vec<NodeId> = headless
        .window(win)
        .expect("win")
        .children(tabs_row)
        .to_vec();
    assert_eq!(
        nodes_before_noop_bump, nodes_after_noop_bump,
        "unrelated catalog bump must perform zero tab DOM rebuilds"
    );

    let labels_after_load = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_id)
        .expect("w")
        .tab_labels(&host);
    assert_eq!(labels_after_load, labels_before_load);

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert_eq!(
            manager
                .stage_mut()
                .with_pane_widget(&p_id, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<MockCandle>()
                        .expect("w")
                        .activate_tab_by_id(&t_hl, ctx)
                }),
            Some(true)
        );
    }
    headless.step_window(win, 16.0).expect("step");

    let hl_coins_pt = {
        let w = headless.window(win).expect("win");
        let children = w.children(tabs_row);
        assert_eq!(find_button_by_icon(w, children[0], IconName::Coins), None);
        let hl_pill = children[2];
        let hl_imgs = collect_descendant_images(w, hl_pill);
        let hl_brand = hl_imgs
            .iter()
            .find(|(_, rid, _)| *rid == IconName::BrandHyperliquid.resource_id())
            .expect("hl brand icon");
        assert_eq!(hl_brand.2, theme.palette.accent);
        let pick = find_button_by_icon(w, hl_pill, IconName::Coins).expect("active hl coins");
        w.node_geometry(pick)
            .expect("pick rect")
            .world_rect
            .center()
    };

    click_at(&mut headless, &mut manager, hl_coins_pt);
    {
        let reqs = picked_requests.lock();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].purpose, InstrumentPickerPurpose::ReplaceTab);
        assert_eq!(reqs[0].tab_id, Some(t_hl));
        assert_eq!(reqs[0].current, Some(sel_hl));
    }
    assert!(
        !manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tabs()
            .tabs()[2]
            .pinned,
        "clicking coins on unpinned preview tab without selecting must not pin it"
    );

    let sel_new = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, "spot"),
        "ETH/USDT",
    ));
    *next_selection.lock() = Some(sel_new.clone());
    click_at(&mut headless, &mut manager, hl_coins_pt);
    {
        let w_ref = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w");
        assert_eq!(w_ref.tabs().tabs()[2].selection, Some(sel_new));
        assert!(w_ref.tabs().tabs()[2].pinned);
        assert_eq!(w_ref.tab_labels(&host)[2], "ETH/USDT");
    }

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert_eq!(
            manager
                .stage_mut()
                .with_pane_widget(&p_id, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<MockCandle>()
                        .expect("w")
                        .activate_tab_by_id(&t_empty, ctx)
                }),
            Some(true)
        );
    }
    headless.step_window(win, 16.0).expect("step");
    {
        let w = headless.window(win).expect("win");
        let empty_pill = w.children(tabs_row)[5];
        assert!(
            find_button_by_icon(w, empty_pill, IconName::Coins).is_some(),
            "active empty tab must show coins button"
        );
        let empty_imgs = collect_descendant_images(w, empty_pill);
        for v in VenueId::ALL {
            assert!(
                empty_imgs
                    .iter()
                    .all(|(_, rid, _)| *rid != venue_brand_icon(v).resource_id()),
                "active empty tab must still omit venue icon"
            );
        }
    }

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert_eq!(
            manager
                .stage_mut()
                .with_pane_widget(&p_id, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<MockCandle>()
                        .expect("w")
                        .activate_tab_by_id(&t_poly, ctx)
                }),
            Some(true)
        );
    }
    headless.step_window(win, 16.0).expect("step");
    {
        let w = headless.window(win).expect("win");
        let poly_pill = w.children(tabs_row)[4];
        let poly_rect = w.node_geometry(poly_pill).expect("poly rect").world_rect;
        assert!(poly_rect.size.width.0 <= 180.5);
        let pick = find_button_by_icon(w, poly_pill, IconName::Coins).expect("poly coins");
        let close = find_button_by_icon(w, poly_pill, IconName::Close).expect("poly close");
        assert_non_zero_area(w, pick);
        assert_non_zero_area(w, close);
        assert_contained_within(w, pick, poly_pill, 1.0);
        assert_contained_within(w, close, poly_pill, 1.0);
        assert_no_visible_text_overlap(w);
    }
}

#[test]
fn instrument_tab_context_menu_and_in_strip_reorder_and_escape_cancel() {
    use parking_lot::Mutex;
    use ui::{
        event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
        math::LogicalPoint,
    };
    use widget::services::PickerHandle;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "ctx-menu-and-reorder",
            LogicalSize::new(px(1200.0), px(720.0)),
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
    let picked_sel = sel("perp", '9');
    let next_pick: Arc<Mutex<Option<InstrumentSelection>>> = Arc::new(Mutex::new(None));
    let np = Arc::clone(&next_pick);
    host.set_instrument_picker(move |_req, cb| {
        if let Some(s) = np.lock().take() {
            cb(s);
        }
        PickerHandle::noop()
    });
    let mut registry = WidgetRegistry::new();
    registry.register_widget::<MockCandle>().expect("candle");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let p_id = PaneId::new_static("p-ctx");
    let t1 = TabId::new_static("t-1");
    let t2 = TabId::new_static("t-2");
    let t3 = TabId::new_static("t-3");
    let cfg = InstrumentTabsConfig {
        tabs: vec![
            InstrumentTabEntry {
                id: t1.clone(),
                selection: Some(sel("perp", 'a')),
                pinned: true,
                config: TabCfg::default(),
            },
            InstrumentTabEntry {
                id: t2.clone(),
                selection: Some(sel("perp", 'b')),
                pinned: false,
                config: TabCfg::default(),
            },
            InstrumentTabEntry {
                id: t3.clone(),
                selection: Some(sel("perp", 'c')),
                pinned: true,
                config: TabCfg::default(),
            },
        ],
        active_tab: 0,
    };
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(WorkspaceId::new_static("ws-ctx")),
        entries: vec![WorkspaceEntry {
            id: WorkspaceId::new_static("ws-ctx"),
            name: SmolStr::new_static("Ctx"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: p_id.clone(),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("test.candle"),
                        config: Some(VersionedWidgetConfig::encode(&cfg).expect("cfg")),
                    },
                    follow_group: None,
                },
            },
        }],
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

    let tick_step = |headless: &mut HeadlessApp, manager: &mut WorkspaceManager| {
        for _ in 0..2 {
            {
                let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
                manager.tick_pending(window, reactive, &registry, &host);
            }
            headless.step_window(win, 16.0).expect("step");
        }
    };

    let click_btn =
        |headless: &mut HeadlessApp, manager: &mut WorkspaceManager, pt: LogicalPoint, button| {
            headless.inject_input(
                win,
                InputKind::PointerDown {
                    position: pt,
                    button,
                    modifiers: Modifiers::empty(),
                },
            );
            headless.inject_input(
                win,
                InputKind::PointerUp {
                    position: pt,
                    button,
                    modifiers: Modifiers::empty(),
                },
            );
            tick_step(headless, manager);
        };

    let tab_pt = |headless: &HeadlessApp, manager: &WorkspaceManager, idx: usize| -> LogicalPoint {
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip();
        let pill = strip.tab_node_at(idx).expect("pill");
        let r = headless
            .window(win)
            .expect("win")
            .node_geometry(pill)
            .expect("geom")
            .world_rect;
        LogicalPoint::new(px(r.origin.x.value() + 14.0), r.center().y)
    };

    let p0 = tab_pt(&headless, &manager, 0);
    let p2 = tab_pt(&headless, &manager, 2);
    let r2 = {
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip();
        headless
            .window(win)
            .expect("win")
            .node_geometry(strip.tab_node_at(2).expect("p2"))
            .expect("g")
            .world_rect
    };
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: p0,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let drag_end_fwd =
        LogicalPoint::new(px(r2.origin.x.value() + r2.size.width.value() - 2.0), p0.y);
    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: drag_end_fwd,
            modifiers: Modifiers::empty(),
        },
    );
    headless.step_window(win, 16.0).expect("step");
    assert!(
        manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip()
            .is_reordering()
    );
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: drag_end_fwd,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    tick_step(&mut headless, &mut manager);
    {
        let w = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w");
        assert_eq!(w.tabs().tab_ids(), vec![t2.clone(), t3.clone(), t1.clone()]);
        let strip = w.tab_strip();
        let dom_pills = headless
            .window(win)
            .expect("win")
            .children(strip.tabs_row());
        assert_eq!(
            dom_pills,
            vec![
                strip.tab_node(&t2).expect("t2"),
                strip.tab_node(&t3).expect("t3"),
                strip.tab_node(&t1).expect("t1"),
            ]
        );
    }

    let p2_after = tab_pt(&headless, &manager, 2);
    let r0_after = {
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip();
        headless
            .window(win)
            .expect("win")
            .node_geometry(strip.tab_node_at(0).expect("p0"))
            .expect("g")
            .world_rect
    };
    let drag_end_back = LogicalPoint::new(px(r0_after.origin.x.value() + 2.0), p2_after.y);
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: p2_after,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: drag_end_back,
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: drag_end_back,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    tick_step(&mut headless, &mut manager);
    assert_eq!(
        manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tabs()
            .tab_ids(),
        vec![t1.clone(), t2.clone(), t3.clone()]
    );

    let p1_esc = tab_pt(&headless, &manager, 1);
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: p1_esc,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(p2.x.value()), p1_esc.y),
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::Escape,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(p2.x.value()), p1_esc.y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    tick_step(&mut headless, &mut manager);
    assert_eq!(
        manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tabs()
            .tab_ids(),
        vec![t1, t2.clone(), t3]
    );

    let t2_pt = tab_pt(&headless, &manager, 1);
    click_btn(&mut headless, &mut manager, t2_pt, PointerButton::Secondary);
    let menu_root = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_id)
        .expect("w")
        .tabs()
        .context_menu_root()
        .expect("unpinned context menu open");
    let pin_pt = {
        let w = headless.window(win).expect("win");
        let rows = w.children(menu_root);
        assert_eq!(rows.len(), 4);
        assert_eq!(w.a11y_label(rows[0]), Some("Select instrument"));
        assert_eq!(w.a11y_label(rows[1]), Some("Pin tab"));
        assert_eq!(w.a11y_label(rows[2]), Some("Close tab"));
        assert_eq!(w.a11y_label(rows[3]), Some("Close other tabs"));
        w.node_geometry(rows[1]).expect("pin").world_rect.center()
    };
    click_btn(&mut headless, &mut manager, pin_pt, PointerButton::Primary);
    assert!(
        manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tabs()
            .tabs()[1]
            .pinned
    );

    click_btn(&mut headless, &mut manager, t2_pt, PointerButton::Secondary);
    let menu_root_pinned = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_id)
        .expect("w")
        .tabs()
        .context_menu_root()
        .expect("pinned menu open");
    let pick_pt = {
        let w = headless.window(win).expect("win");
        let rows = w.children(menu_root_pinned);
        assert_eq!(rows.len(), 3);
        assert_eq!(w.a11y_label(rows[0]), Some("Select instrument"));
        assert_eq!(w.a11y_label(rows[1]), Some("Close tab"));
        assert_eq!(w.a11y_label(rows[2]), Some("Close other tabs"));
        w.node_geometry(rows[0]).expect("pick").world_rect.center()
    };
    *next_pick.lock() = Some(picked_sel.clone());
    click_btn(&mut headless, &mut manager, pick_pt, PointerButton::Primary);
    assert_eq!(
        manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tabs()
            .tabs()[1]
            .selection,
        Some(picked_sel)
    );

    let t2_pt2 = tab_pt(&headless, &manager, 1);
    click_btn(
        &mut headless,
        &mut manager,
        t2_pt2,
        PointerButton::Secondary,
    );
    let menu_close_others = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_id)
        .expect("w")
        .tabs()
        .context_menu_root()
        .expect("menu");
    let close_others_pt = {
        let w = headless.window(win).expect("win");
        let rows = w.children(menu_close_others);
        w.node_geometry(rows[2]).expect("co").world_rect.center()
    };
    click_btn(
        &mut headless,
        &mut manager,
        close_others_pt,
        PointerButton::Primary,
    );
    assert_eq!(
        manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tabs()
            .tab_ids(),
        vec![t2.clone()]
    );

    let sole_pt = tab_pt(&headless, &manager, 0);
    click_btn(
        &mut headless,
        &mut manager,
        sole_pt,
        PointerButton::Secondary,
    );
    let menu_sole = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_id)
        .expect("w")
        .tabs()
        .context_menu_root()
        .expect("sole menu");
    let close_sole_pt = {
        let w = headless.window(win).expect("win");
        let rows = w.children(menu_sole);
        assert_eq!(rows.len(), 2);
        assert_eq!(w.a11y_label(rows[0]), Some("Select instrument"));
        assert_eq!(w.a11y_label(rows[1]), Some("Close tab"));
        w.node_geometry(rows[1]).expect("close").world_rect.center()
    };
    click_btn(
        &mut headless,
        &mut manager,
        close_sole_pt,
        PointerButton::Primary,
    );
    {
        let w = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w");
        assert_eq!(w.tabs().tab_count(), 1);
        assert_eq!(w.tabs().tabs()[0].selection, None);
        assert_eq!(
            w.tab_strip().tab_close_button(&t2),
            None,
            "sole empty instrument tab must hide close button"
        );
    }

    let sole_empty_pt = tab_pt(&headless, &manager, 0);
    click_btn(
        &mut headless,
        &mut manager,
        sole_empty_pt,
        PointerButton::Middle,
    );
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        let closed =
            manager
                .stage_mut()
                .with_pane_widget(&p_id, window, reactive, &host, |any, ctx| {
                    let w = any.downcast_mut::<MockCandle>().expect("w");
                    w.close_tab(&t2, ctx)
                });
        assert_eq!(closed, Some(false));
    }
    headless.step_window(win, 16.0).expect("step");

    click_btn(
        &mut headless,
        &mut manager,
        sole_empty_pt,
        PointerButton::Secondary,
    );
    let menu_sole_empty = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_id)
        .expect("w")
        .tabs()
        .context_menu_root()
        .expect("sole empty menu");
    {
        let w = headless.window(win).expect("win");
        let rows = w.children(menu_sole_empty);
        assert_eq!(
            rows.len(),
            1,
            "sole empty tab context menu must omit Close tab"
        );
        assert_eq!(w.a11y_label(rows[0]), Some("Select instrument"));
    }

    let added_empty_id = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_id, window, reactive, &host, |any, ctx| {
                let w = any.downcast_mut::<MockCandle>().expect("w");
                w.add_tab(None, true, ctx)
            })
            .expect("added empty tab")
    };
    headless.step_window(win, 16.0).expect("step");
    {
        let w = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w");
        assert_eq!(w.tabs().tab_count(), 2);
        assert!(w.tab_strip().tab_close_button(&t2).is_some());
        assert!(w.tab_strip().tab_close_button(&added_empty_id).is_some());
    }

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        let closed =
            manager
                .stage_mut()
                .with_pane_widget(&p_id, window, reactive, &host, |any, ctx| {
                    let w = any.downcast_mut::<MockCandle>().expect("w");
                    w.close_tab(&added_empty_id, ctx)
                });
        assert_eq!(closed, Some(true));
    }
    headless.step_window(win, 16.0).expect("step");
    {
        let w = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w");
        assert_eq!(w.tabs().tab_count(), 1);
        assert_eq!(w.tabs().tabs()[0].selection, None);
        assert_eq!(w.tab_strip().tab_close_button(&t2), None);
    }
}

#[test]
fn plain_header_widgets_render_zero_default_title_and_schema_v2_quarantines_v1() {
    use tempfile::tempdir;

    struct CustomButtonWidget;
    impl Widget for CustomButtonWidget {
        type Config = ();
        type Warm = ();
        const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
            WidgetId::new_static("test.custom_btn"),
            "widget.mock.news",
            WidgetCategory::Intelligence,
            IconName::Bell,
            WidgetConfigSchemaVersion::V1,
        );
        fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
            mount_trailing_header(&mut ctx.ui, init.header_slot);
            ctx.ui.mount_text(
                init.header_slot,
                SmolStr::new_static("Action"),
                ui::theme::TextRole::Body,
                ctx.ui.theme.palette.text_primary,
                LayoutStyle::default(),
            );
            Self
        }
        fn config(&self) -> Self::Config {}
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "plain-header-audit",
            LogicalSize::new(px(900.0), px(500.0)),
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
    registry.register_widget::<MockNews>().expect("news");
    registry
        .register_widget::<CustomButtonWidget>()
        .expect("btn");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let p_empty_hdr = PaneId::new_static("p-empty-hdr");
    let p_btn_hdr = PaneId::new_static("p-btn-hdr");
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(WorkspaceId::new_static("ws-hdr")),
        entries: vec![WorkspaceEntry {
            id: WorkspaceId::new_static("ws-hdr"),
            name: SmolStr::new_static("Hdr"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: p_empty_hdr.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("test.news"),
                            config: None,
                        },
                        follow_group: None,
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: p_btn_hdr.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("test.custom_btn"),
                            config: None,
                        },
                        follow_group: None,
                    },
                }),
            },
        }],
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

    let collect_texts = |w: &ui::app::Window, root: NodeId| -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if let Some(t) = w.text_content(n) {
                out.push(t.text.to_string());
            }
            for &ch in w.children(n).iter().rev() {
                stack.push(ch);
            }
        }
        out
    };

    let empty_chrome = manager
        .stage()
        .pane_chrome_nodes(&p_empty_hdr)
        .expect("empty");
    let btn_chrome = manager.stage().pane_chrome_nodes(&p_btn_hdr).expect("btn");
    {
        let w = headless.window(win).expect("win");
        assert!(collect_texts(w, empty_chrome.header_row).is_empty());
        assert!(w.children(empty_chrome.header_slot).is_empty());
        let btn_texts = collect_texts(w, btn_chrome.header_row);
        assert_eq!(btn_texts, vec!["Action".to_string()]);
        assert!(!btn_texts.iter().any(|t| t == "News"));
    }

    let snap = manager.snapshot_document();
    assert_eq!(snap.schema_version, WORKSPACES_SCHEMA_VERSION);
    let json = serde_json::to_string(&snap).expect("serialize v2");
    let decoded: WorkspacesDocument = serde_json::from_str(&json).expect("deserialize v2");
    assert_eq!(decoded, snap);

    let dir = tempdir().expect("tempdir");
    let v1_path = dir.path().join("workspaces.json");
    let v1_json = r#"{"schema_version":1,"entries":[{"id":"ws-old","name":"Old","layout":{"type":"pane","pane":{"id":"p1","content":{"type":"empty"}}}}],"active":"ws-old"}"#;
    std::fs::write(&v1_path, v1_json).expect("write v1");
    let recovered = load_or_recover(&v1_path, "Fresh").expect("recover v1");
    assert!(recovered.recovery.is_some());
    assert_eq!(recovered.document.schema_version, WORKSPACES_SCHEMA_VERSION);
    let quarantined = recovered.recovery.expect("recovery info").backup_path;
    assert!(quarantined.exists());
}

#[test]
fn tab_strip_single_tab_staged_compression_and_ultra_narrow_clipping() {
    use parking_lot::Mutex;
    use ui::{
        event::{InputKind, Modifiers, PointerButton},
        math::LogicalPoint,
    };
    use widget::{
        headless::assertions::{assert_contained_within, assert_non_zero_area},
        services::{InstrumentPickerRequest, PickerHandle},
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "single-tab-compression",
            LogicalSize::new(px(1200.0), px(600.0)),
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

    let picked_requests: Arc<Mutex<Vec<InstrumentPickerRequest>>> =
        Arc::new(Mutex::new(Vec::new()));
    let req_log = Arc::clone(&picked_requests);
    host.set_instrument_picker(move |req, _cb| {
        req_log.lock().push(req);
        PickerHandle::noop()
    });

    let mut registry = WidgetRegistry::new();
    registry.register_widget::<MockCandle>().expect("candle");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let p_id = PaneId::new_static("p-single");
    let t_id = TabId::new_static("t-single");
    let sel_long = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, "usd-m-perp"),
        "SUPER_LONG_SINGLE_TAB_INSTRUMENT_LABEL_FOR_TRUNCATION",
    ));
    let cfg = InstrumentTabsConfig {
        tabs: vec![InstrumentTabEntry {
            id: t_id.clone(),
            selection: Some(sel_long),
            pinned: true,
            config: TabCfg::default(),
        }],
        active_tab: 0,
    };
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(WorkspaceId::new_static("ws-single")),
        entries: vec![WorkspaceEntry {
            id: WorkspaceId::new_static("ws-single"),
            name: SmolStr::new_static("Single"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: p_id.clone(),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("test.candle"),
                        config: Some(VersionedWidgetConfig::encode(&cfg).expect("cfg")),
                    },
                    follow_group: None,
                },
            },
        }],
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

    let find_label = |w: &ui::app::Window, pill: NodeId| -> Option<NodeId> {
        let mut stack = vec![pill];
        while let Some(node) = stack.pop() {
            if w.text_content(node).is_some() {
                return Some(node);
            }
            for &ch in w.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        None
    };

    let find_brand_icon = |w: &ui::app::Window, pill: NodeId| -> Option<NodeId> {
        let mut stack = vec![pill];
        while let Some(node) = stack.pop() {
            if let Some(img) = w.image_content(node)
                && img.resource_id == IconName::BrandBinance.resource_id()
            {
                return Some(node);
            }
            for &ch in w.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        None
    };

    let (wide_label_w, wide_pill_w) = {
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip();
        let w = headless.window(win).expect("win");
        let pill = strip.tab_node(&t_id).expect("pill");
        let scroll_box = strip.scroll_box();
        let add_btn = strip.add_button_node();
        assert_eq!(w.scroll_max_offset(scroll_box).x.0, 0.0);
        let pill_rect = w.node_geometry(pill).expect("pill").world_rect;
        let scroll_rect = w.node_geometry(scroll_box).expect("scroll").world_rect;
        let add_rect = w.node_geometry(add_btn).expect("add").world_rect;
        assert!(pill_rect.size.width.0 <= 180.5);
        assert!(
            (add_rect.origin.x.0 - (scroll_rect.origin.x.0 + scroll_rect.size.width.0) - 4.0).abs()
                <= 1.0,
            "add_btn must hug scroll_box when spare width exists"
        );
        let label_node = find_label(w, pill).expect("label");
        let label_rect = w.node_geometry(label_node).expect("label").world_rect;
        (label_rect.size.width.0, pill_rect.size.width.0)
    };
    assert!(wide_label_w > 40.0);
    assert!(wide_pill_w >= 170.0);

    headless.resize_window(
        win,
        LogicalSize::new(px(268.0), px(600.0)),
        ScaleFactor::ONE,
    );
    headless.step_window(win, 16.0).expect("step stage 1");

    let coins_center = {
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip();
        let w = headless.window(win).expect("win");
        let strip_root = strip.root();
        let scroll_box = strip.scroll_box();
        let pill = strip.tab_node(&t_id).expect("pill");
        let add_btn = strip.add_button_node();
        let leading_icon = find_brand_icon(w, pill).expect("leading icon");
        let label_node = find_label(w, pill).expect("label");
        let coins_btn = strip.tab_inline_action_button(&t_id).expect("coins");
        let close_btn = strip.tab_close_button(&t_id).expect("close");

        assert_eq!(
            w.scroll_max_offset(scroll_box).x.0,
            0.0,
            "single tab must compress rather than scroll"
        );
        let strip_rect = w.node_geometry(strip_root).expect("strip").world_rect;
        let pill_rect = w.node_geometry(pill).expect("pill").world_rect;
        let label_rect = w.node_geometry(label_node).expect("label").world_rect;
        let add_rect = w.node_geometry(add_btn).expect("add").world_rect;

        assert!(pill_rect.size.width.0 < wide_pill_w - 20.0);
        assert!(label_rect.size.width.0 < wide_label_w);
        assert!(label_rect.size.width.0 > 5.0);

        for node in [leading_icon, coins_btn, close_btn] {
            assert_non_zero_area(w, node);
            assert_contained_within(w, node, pill, 1.0);
        }
        assert_non_zero_area(w, add_btn);
        assert_contained_within(w, add_btn, strip_root, 1.0);
        assert!(
            pill_rect.origin.x.0 + pill_rect.size.width.0 <= add_rect.origin.x.0 + 0.5,
            "pill must not overlap add_btn"
        );
        assert!(
            add_rect.origin.x.0 + add_rect.size.width.0
                <= strip_rect.origin.x.0 + strip_rect.size.width.0 + 1.0
        );

        w.node_geometry(coins_btn)
            .expect("coins")
            .world_rect
            .center()
    };

    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: coins_center,
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: coins_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: coins_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager.tick_pending(window, reactive, &registry, &host);
    }
    headless.step_window(win, 16.0).expect("step click");
    assert_eq!(picked_requests.lock().len(), 1);

    headless.resize_window(
        win,
        LogicalSize::new(px(195.0), px(600.0)),
        ScaleFactor::ONE,
    );
    headless.step_window(win, 16.0).expect("step stage 2");

    {
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip();
        let w = headless.window(win).expect("win");
        let strip_root = strip.root();
        let scroll_box = strip.scroll_box();
        let pill = strip.tab_node(&t_id).expect("pill");
        let add_btn = strip.add_button_node();
        let label_node = find_label(w, pill).expect("label");
        let close_btn = strip.tab_close_button(&t_id).expect("close");

        assert_eq!(w.scroll_max_offset(scroll_box).x.0, 0.0);
        let strip_rect = w.node_geometry(strip_root).expect("strip").world_rect;
        let scroll_rect = w.node_geometry(scroll_box).expect("scroll").world_rect;
        let pill_rect = w.node_geometry(pill).expect("pill").world_rect;
        let label_rect = w.node_geometry(label_node).expect("label").world_rect;
        let close_rect = w.node_geometry(close_btn).expect("close").world_rect;
        let add_rect = w.node_geometry(add_btn).expect("add").world_rect;

        assert!(
            label_rect.size.width.0 <= 0.5,
            "label must collapse to 0px before trailing buttons clip, got {}",
            label_rect.size.width.0
        );
        assert!(
            close_rect.origin.x.0 + close_rect.size.width.0
                > pill_rect.origin.x.0 + pill_rect.size.width.0 + 0.5,
            "trailing close_btn must clip cleanly past pill edge when < chrome_w"
        );
        assert!(
            pill_rect.origin.x.0 + pill_rect.size.width.0
                <= scroll_rect.origin.x.0 + scroll_rect.size.width.0 + 0.5
        );
        assert!(scroll_rect.origin.x.0 + scroll_rect.size.width.0 <= add_rect.origin.x.0 + 0.5);
        assert_non_zero_area(w, add_btn);
        assert!(
            add_rect.origin.x.0 + add_rect.size.width.0
                <= strip_rect.origin.x.0 + strip_rect.size.width.0 + 1.0
        );
        let _ = LogicalPoint::ZERO;
    }
}

#[test]
fn tab_strip_multi_tab_compression_then_scroll_pinned_add_and_reorder_bounds() {
    use ui::{
        event::{InputKind, Modifiers, PointerButton},
        math::LogicalPoint,
    };
    use widget::headless::assertions::assert_non_zero_area;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "multi-tab-scroll-and-pinned-add",
            LogicalSize::new(px(1200.0), px(600.0)),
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
    registry.register_widget::<MockCandle>().expect("candle");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let p_id = PaneId::new_static("p-multi");
    let t1 = TabId::new_static("t-1");
    let t2 = TabId::new_static("t-2");
    let t3 = TabId::new_static("t-3");
    let t4 = TabId::new_static("t-4");
    let make_entry = |id: TabId, sym: &'static str| InstrumentTabEntry {
        id,
        selection: Some(InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Binance, "usd-m-perp"),
            sym,
        ))),
        pinned: true,
        config: TabCfg::default(),
    };
    let cfg = InstrumentTabsConfig {
        tabs: vec![
            make_entry(t1.clone(), "BTCUSDT-PERP-LONG"),
            make_entry(t2.clone(), "ETHUSDT-PERP-LONG"),
            make_entry(t3.clone(), "SOLUSDT-PERP-LONG"),
            make_entry(t4.clone(), "AVAXUSDT-PERP-LONG"),
        ],
        active_tab: 0,
    };
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(WorkspaceId::new_static("ws-multi")),
        entries: vec![WorkspaceEntry {
            id: WorkspaceId::new_static("ws-multi"),
            name: SmolStr::new_static("Multi"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: p_id.clone(),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("test.candle"),
                        config: Some(VersionedWidgetConfig::encode(&cfg).expect("cfg")),
                    },
                    follow_group: None,
                },
            },
        }],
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
    headless.step_window(win, 16.0).expect("step wide");

    let wide_pill_widths: Vec<f32> = {
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip();
        let w = headless.window(win).expect("win");
        assert_eq!(w.scroll_max_offset(strip.scroll_box()).x.0, 0.0);
        [&t1, &t2, &t3, &t4]
            .iter()
            .map(|id| {
                w.node_geometry(strip.tab_node(id).expect("pill"))
                    .expect("rect")
                    .world_rect
                    .size
                    .width
                    .0
            })
            .collect()
    };

    headless.resize_window(
        win,
        LogicalSize::new(px(480.0), px(600.0)),
        ScaleFactor::ONE,
    );
    headless.step_window(win, 16.0).expect("step medium-narrow");

    {
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip();
        let w = headless.window(win).expect("win");
        let strip_root = strip.root();
        let scroll_box = strip.scroll_box();
        let add_btn = strip.add_button_node();
        assert!(
            w.scroll_max_offset(scroll_box).x.0 <= 0.5,
            "medium-narrow multi-tab must compress cooperatively with zero scroll, got {}",
            w.scroll_max_offset(scroll_box).x.0
        );
        for (idx, id) in [&t1, &t2, &t3, &t4].iter().enumerate() {
            let pw = w
                .node_geometry(strip.tab_node(id).expect("pill"))
                .expect("rect")
                .world_rect
                .size
                .width
                .0;
            assert!(
                pw < wide_pill_widths[idx] - 5.0,
                "tab {idx} must shrink cooperatively ({pw} vs {})",
                wide_pill_widths[idx]
            );
            assert!(
                pw >= 63.5,
                "tab {idx} must stay >= MULTI_TAB_MIN_WIDTH_PX, got {pw}"
            );
        }
        let strip_rect = w.node_geometry(strip_root).expect("strip").world_rect;
        let add_rect = w.node_geometry(add_btn).expect("add").world_rect;
        assert_non_zero_area(w, add_btn);
        assert!(
            add_rect.origin.x.0 + add_rect.size.width.0
                <= strip_rect.origin.x.0 + strip_rect.size.width.0 + 1.0
        );
    }

    headless.resize_window(
        win,
        LogicalSize::new(px(340.0), px(600.0)),
        ScaleFactor::ONE,
    );
    headless.step_window(win, 16.0).expect("step overflow");

    let (scroll_box, scroll_w, max_scroll_x) = {
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip();
        let w = headless.window(win).expect("win");
        let strip_root = strip.root();
        let scroll_box = strip.scroll_box();
        let add_btn = strip.add_button_node();
        let max_x = w.scroll_max_offset(scroll_box).x.0;
        assert!(
            max_x > 10.0,
            "multi-tab narrower than n * MULTI_TAB_MIN_WIDTH_PX must engage horizontal scroll, got {max_x}"
        );
        for (idx, id) in [&t1, &t2, &t3, &t4].iter().enumerate() {
            let pw = w
                .node_geometry(strip.tab_node(id).expect("pill"))
                .expect("rect")
                .world_rect
                .size
                .width
                .0;
            assert!(
                pw >= 63.5 && pw < wide_pill_widths[idx] - 20.0,
                "tab {idx} must compress toward MULTI_TAB_MIN_WIDTH_PX (64px) without collapsing below it, got {pw}"
            );
        }
        let strip_rect = w.node_geometry(strip_root).expect("strip").world_rect;
        let scroll_rect = w.node_geometry(scroll_box).expect("scroll").world_rect;
        let add_rect = w.node_geometry(add_btn).expect("add").world_rect;
        assert_non_zero_area(w, add_btn);
        assert!(add_rect.size.width.0 >= 23.5);
        assert!(scroll_rect.origin.x.0 + scroll_rect.size.width.0 <= add_rect.origin.x.0 + 0.5);
        assert!(
            add_rect.origin.x.0 + add_rect.size.width.0
                <= strip_rect.origin.x.0 + strip_rect.size.width.0 + 1.0
        );
        (scroll_box, scroll_rect.size.width.0, max_x)
    };

    {
        let (window, _) = headless.window_and_reactive_mut(win).expect("win");
        assert!(window.set_scroll_offset(scroll_box, LogicalPoint::new(px(max_scroll_x), px(0.0))));
    }
    headless.step_window(win, 16.0).expect("step scrolled");

    let (drag_start, drag_end, expected_ins) = {
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip();
        let w = headless.window(win).expect("win");
        let r3 = w.node_screen_rect(strip.tab_node(&t3).expect("t3"));
        let r4 = w.node_screen_rect(strip.tab_node(&t4).expect("t4"));
        let start = LogicalPoint::new(px(r3.origin.x.0 + 12.0), r3.center().y);
        let end = LogicalPoint::new(px(r4.origin.x.0 + r4.size.width.0 - 2.0), r3.center().y);
        let ins = strip.insertion_index_at(w, end);
        (start, end, ins)
    };
    assert_eq!(expected_ins, Some(4));

    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: drag_start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: drag_end,
            modifiers: Modifiers::empty(),
        },
    );
    headless.step_window(win, 16.0).expect("step reorder");
    {
        let strip = manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tab_strip();
        assert!(strip.is_reordering());
        let w = headless.window(win).expect("win");
        let tx = w.node_motion(strip.reorder_indicator_node()).translate.x;
        assert!(
            (0.0..=(scroll_w - 2.0 + 0.01)).contains(&tx),
            "reorder indicator translate.x ({tx}) must stay within scroll_box (0..={})",
            scroll_w - 2.0
        );
    }
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: drag_end,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    for _ in 0..2 {
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager.tick_pending(window, reactive, &registry, &host);
        }
        headless.step_window(win, 16.0).expect("step commit");
    }
    assert_eq!(
        manager
            .stage()
            .pane_widget_ref::<MockCandle>(&p_id)
            .expect("w")
            .tabs()
            .tab_ids(),
        vec![t1, t2, t4, t3]
    );
}

#[test]
fn tab_strip_short_closable_tabs_right_align_close_button_and_center_click_activates() {
    use std::{cell::RefCell, rc::Rc};

    use ui::{
        event::{InputKind, Modifiers, PointerButton},
        math::LogicalPoint,
        style::VisualStyle,
    };
    use widget::tab_strip::{PaneTabItem, PaneTabStrip, PaneTabStripConfig, TabStripEvent};

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "short-closable-tabs",
            LogicalSize::new(px(1000.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig::default());
    let sink = Rc::new(RefCell::new(Vec::new()));
    let (header_row, mut strip) = {
        let window = headless.window_mut(win).expect("win");
        let mut ctx = UiContext::new(window, theme.clone());
        let canvas = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let header_row = ctx.mount_box(
            canvas,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(31.0))
                .align_center(),
            VisualStyle::default(),
        );
        let strip = PaneTabStrip::mount(
            &mut ctx,
            header_row,
            PaneId::new_static("p-short"),
            sink,
            PaneTabStripConfig {
                show_add_button: false,
                ..Default::default()
            },
        );
        (header_row, strip)
    };

    let make_item = |id: &'static str, label: &'static str, active: bool| PaneTabItem {
        id: TabId::new_static(id),
        label: SmolStr::new_static(label),
        leading_icon: None,
        accented: false,
        show_dot: false,
        active,
        closable: true,
        inline_action: None,
    };

    {
        let window = headless.window_mut(win).expect("win");
        let mut ctx = UiContext::new(window, theme.clone());
        strip.sync(
            &mut ctx,
            &[make_item("all", "All", true)],
            &PaneTabStripConfig {
                show_add_button: false,
                ..Default::default()
            },
            false,
        );
    }
    headless.step_window(win, 16.0).expect("step single short");
    {
        let w = headless.window(win).expect("win");
        let single_w = w
            .node_geometry(strip.tab_node(&TabId::new_static("all")).expect("all"))
            .expect("rect")
            .world_rect
            .size
            .width
            .0;
        let row_w = w
            .node_geometry(header_row)
            .expect("row")
            .world_rect
            .size
            .width
            .0;
        assert!(
            single_w < row_w * 0.25,
            "single short tab must keep compact natural width rather than stretching ({single_w} vs {row_w})"
        );
    }

    let items = vec![
        make_item("all", "All", true),
        make_item("us", "US", false),
        make_item("hk", "HK", false),
    ];
    {
        let window = headless.window_mut(win).expect("win");
        let mut ctx = UiContext::new(window, theme);
        strip.sync(
            &mut ctx,
            &items,
            &PaneTabStripConfig {
                show_add_button: false,
                ..Default::default()
            },
            false,
        );
    }
    headless.step_window(win, 16.0).expect("step multi short");

    let us_id = TabId::new_static("us");
    let us_center = {
        let w = headless.window(win).expect("win");
        let us_pill = strip.tab_node(&us_id).expect("us pill");
        let us_close = strip.tab_close_button(&us_id).expect("us close");
        let pill_rect = w.node_geometry(us_pill).expect("pill rect").world_rect;
        let close_rect = w.node_geometry(us_close).expect("close rect").world_rect;
        let center = pill_rect.center();
        let pill_right = pill_rect.origin.x.0 + pill_rect.size.width.0;
        let close_right = close_rect.origin.x.0 + close_rect.size.width.0;
        assert!(
            close_rect.origin.x.0 > center.x.0 + 4.0,
            "close_btn ({close_rect:?}) must sit right of pill center ({center:?})"
        );
        assert!(
            (pill_right - close_right - 6.0).abs() <= 1.5,
            "close_btn must sit near pill right edge ({close_right} vs {pill_right})"
        );
        center
    };

    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: us_center,
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: us_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: us_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    headless.step_window(win, 16.0).expect("step click");

    let events = strip.drain_events();
    assert_eq!(events, vec![TabStripEvent::Click(us_id)]);
    let _ = LogicalPoint::ZERO;
}

#[test]
fn preload_and_postload_tab_labels_match_for_all_five_normalized_kinds() {
    use widget::headless::assertions::dom_nodes;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "preload-postload-normalized-tabs",
            LogicalSize::new(px(1200.0), px(640.0)),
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
    registry.register_widget::<MockCandle>().expect("candle");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };

    let expected_symbols = [
        "BTC/USDT:USDT",
        "AAPL/USD",
        "HYPE/USDC#107",
        "BTC/USD:BTC-261225-100000-C",
        "BTC > 74456 (Yes)",
    ];
    let selections = [
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Binance, "usd-m-perp"),
            expected_symbols[0],
        )),
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Longbridge, "us"),
            expected_symbols[1],
        )),
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Hyperliquid, "core-spot"),
            expected_symbols[2],
        )),
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Okx, "swap"),
            expected_symbols[3],
        )),
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core"),
            expected_symbols[4],
        )),
    ];

    let p_id = PaneId::new_static("p-preload");
    let tabs_cfg = InstrumentTabsConfig {
        tabs: selections
            .iter()
            .enumerate()
            .map(|(idx, sel)| InstrumentTabEntry {
                id: TabId::new(format!("t-pre-{idx}")),
                selection: Some(sel.clone()),
                pinned: true,
                config: TabCfg::default(),
            })
            .collect(),
        active_tab: 0,
    };
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(WorkspaceId::new_static("ws-preload")),
        entries: vec![WorkspaceEntry {
            id: WorkspaceId::new_static("ws-preload"),
            name: SmolStr::new_static("Preload"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: p_id.clone(),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("test.candle"),
                        config: Some(VersionedWidgetConfig::encode(&tabs_cfg).expect("cfg")),
                    },
                    follow_group: None,
                },
            },
        }],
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

    let collect_dom_tab_labels = |window: &ui::app::Window| -> Vec<String> {
        dom_nodes(window)
            .into_iter()
            .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Tab))
            .filter_map(|n| n.a11y_label)
            .collect()
    };

    let labels_before = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_id)
        .expect("w")
        .tab_labels(&host);
    let dom_before = collect_dom_tab_labels(headless.window(win).expect("win"));
    let expected_vec: Vec<SmolStr> = expected_symbols
        .iter()
        .map(|s| SmolStr::new_static(s))
        .collect();
    assert_eq!(labels_before, expected_vec);
    assert_eq!(
        dom_before,
        expected_symbols
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
    );

    host.catalog.bump();
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager.tick_pending(window, reactive, &registry, &host);
    }
    headless.step_window(win, 16.0).expect("step");

    let labels_after = manager
        .stage()
        .pane_widget_ref::<MockCandle>(&p_id)
        .expect("w")
        .tab_labels(&host);
    let dom_after = collect_dom_tab_labels(headless.window(win).expect("win"));
    assert_eq!(labels_after, labels_before);
    assert_eq!(dom_after, dom_before);
}
