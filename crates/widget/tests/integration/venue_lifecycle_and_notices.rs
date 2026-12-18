use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::{locale::Locale, translate::Translate};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentSelection, ListingKey},
    memory::InMemoryMarketHub,
    ports::VenueDirectory,
    venue::{CapabilityId, VenueId, VenueMask, VenueRoute},
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui::{
    controls::button::ButtonTone,
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::LayoutStyle,
    theme::{ThemeConfig, ThemeSignal},
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    headless::{assertions, harness::WidgetHarness},
    identity::WidgetId,
    instrument_tabs::{
        DefaultTabConfig, InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot,
        InstrumentTabs, InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
    },
    pane::{
        tree::SplitPlacement,
        workspace::{StageEnv, WorkspaceManager},
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WidgetConfig, WidgetConfigSchemaVersion, WorkspaceEntry,
        WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::{LanguageState, VenueHostRequest, VenueStateTracker, WidgetHost},
    status::{
        ACTION_CONFIGURE_CREDENTIALS, ACTION_OPEN_CONNECTION_CENTER, ACTION_SELECT_INSTRUMENT,
        LocalizedText, NoticeSpec, WidgetStatusState, action_connect_venue, decode_connect_venue,
        no_venue_connected_notice, venue_waiting_notice,
    },
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct MultiNoticeCfg {
    notice: Option<NoticeChoice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum NoticeChoice {
    MultiAction,
    WaitingVenue(VenueId),
}

impl WidgetConfig for MultiNoticeCfg {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct MultiNoticeWidget {
    cfg: MultiNoticeCfg,
    received: Rc<RefCell<Vec<u16>>>,
    last_venue_gen: u64,
}

impl MultiNoticeWidget {
    fn current_notice(cfg: &MultiNoticeCfg, ctx: &WidgetContext<'_>) -> NoticeSpec {
        match cfg.notice {
            Some(NoticeChoice::WaitingVenue(venue)) => {
                let state = ctx.host.venue_state(venue);
                let needs_creds = ctx.host.needs_credentials(venue);
                venue_waiting_notice(
                    venue,
                    &state,
                    needs_creds,
                    &ctx.host.language,
                    Some((
                        ACTION_SELECT_INSTRUMENT,
                        LocalizedText::key("widget.common.switch_instrument"),
                    )),
                )
            }
            _ => NoticeSpec::new(LocalizedText::key("widget.common.no_venue_connected_title"))
                .with_description(LocalizedText::key("widget.common.no_venue_connected_desc"))
                .with_icon(Some(IconName::WifiSlash))
                .with_primary_action(
                    action_connect_venue(VenueId::Binance),
                    LocalizedText::literal(SmolStr::new_static("Connect Alpha")),
                )
                .with_secondary_action(
                    ACTION_SELECT_INSTRUMENT,
                    LocalizedText::literal(SmolStr::new_static("Pick Symbol")),
                )
                .with_action(
                    ACTION_OPEN_CONNECTION_CENTER,
                    LocalizedText::literal(SmolStr::new_static("Connections Panel")),
                    ButtonTone::Default,
                ),
        }
    }
}

impl Widget for MultiNoticeWidget {
    type Config = MultiNoticeCfg;
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.multi_notice"),
        "widget.names.candlestick",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    );

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let received = Rc::new(RefCell::new(Vec::new()));
        let notice = Self::current_notice(&init.config, ctx);
        ctx.set_status(WidgetStatusState::Waiting(notice), false);
        Self {
            cfg: init.config,
            received,
            last_venue_gen: ctx.host.venue_tracker_generation(),
        }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let venue_gen = ctx.host.venue_tracker_generation();
        if venue_gen != self.last_venue_gen {
            self.last_venue_gen = venue_gen;
            let notice = Self::current_notice(&self.cfg, ctx);
            ctx.set_status(WidgetStatusState::Waiting(notice), false);
        }
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        self.received.borrow_mut().push(action_id);
        if let Some(venue) = decode_connect_venue(action_id) {
            ctx.request_venue_action(VenueHostRequest::Connect(venue));
        } else if action_id == ACTION_CONFIGURE_CREDENTIALS {
            if let Some(NoticeChoice::WaitingVenue(venue)) = self.cfg.notice {
                ctx.request_venue_action(VenueHostRequest::ConfigureCredentials(venue));
            }
        } else if action_id == ACTION_OPEN_CONNECTION_CENTER {
            ctx.request_venue_action(VenueHostRequest::OpenConnectionCenter);
        }
    }

    fn referenced_venues(&self) -> VenueMask {
        match self.cfg.notice {
            Some(NoticeChoice::WaitingVenue(v)) => VenueMask::single(v),
            _ => VenueMask::EMPTY,
        }
    }

    fn config(&self) -> Self::Config {
        self.cfg.clone()
    }
}

struct TabbedTestBody;

impl InstrumentTabBehavior for TabbedTestBody {
    type TabConfig = DefaultTabConfig;
    type TabWarm = ();

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if let Some(sel) = &tab.selection {
            let venue = sel.listing.route.venue;
            let state = ctx.host.venue_state(venue);
            if matches!(state, VenueLoadState::Loaded) {
                tab.status = WidgetStatusState::Ready;
                tab.has_content = true;
            } else {
                tab.status = WidgetStatusState::Waiting(venue_waiting_notice(
                    venue,
                    &state,
                    ctx.host.needs_credentials(venue),
                    &ctx.host.language,
                    Some((
                        ACTION_SELECT_INSTRUMENT,
                        LocalizedText::key("widget.common.switch_instrument"),
                    )),
                ));
                tab.has_content = false;
            }
        } else {
            tab.status = WidgetStatusState::Waiting(
                NoticeSpec::new(LocalizedText::key("widget.candlestick.select_instrument"))
                    .with_primary_action(
                        ACTION_SELECT_INSTRUMENT,
                        LocalizedText::key("widget.candlestick.select_instrument"),
                    ),
            );
            tab.has_content = false;
        }
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn poll_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.activate_tab(active_tab, ctx);
    }
}

struct TabbedTestWidget {
    tabs: InstrumentTabs<DefaultTabConfig, ()>,
    body: TabbedTestBody,
}

impl TabbedTestWidget {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::Candlesticks);

    fn tabs(&self) -> &InstrumentTabs<DefaultTabConfig, ()> {
        &self.tabs
    }
}

impl Widget for TabbedTestWidget {
    type Config = InstrumentTabsConfig<DefaultTabConfig>;
    type Warm = InstrumentTabsWarm<()>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.tabbed_venue"),
        "widget.names.candlestick",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = TabbedTestBody;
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

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_surface_action(action_id, &mut self.body, ctx);
    }

    fn referenced_venues(&self) -> VenueMask {
        self.tabs.referenced_venues()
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

fn sel_for(venue: VenueId, scope: &'static str, symbol: &'static str) -> InstrumentSelection {
    InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(venue, scope),
        symbol,
    ))
}

#[test]
fn multi_action_notice_renders_routes_action_ids_and_is_zero_churn_when_unchanged() {
    let catalog = i18n_locales::catalog::embedded();
    let mut harness = WidgetHarness::for_widget::<MultiNoticeWidget>(
        catalog,
        MultiNoticeCfg {
            notice: Some(NoticeChoice::MultiAction),
        },
        |_, _, _| {},
    );
    harness.pump_until_idle(10);

    assertions::assert_contains_text(harness.window(), "Connect Alpha");
    assertions::assert_contains_text(harness.window(), "Pick Symbol");
    assertions::assert_contains_text(harness.window(), "Connections Panel");
    harness.run_standard_ui_gates();

    let pane = harness.primary_pane.clone();
    let nodes_before = harness.window().live_node_count();
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness.manager.stage_mut().with_pane_widget(
            &pane,
            window,
            reactive,
            &harness.host,
            |any, ctx| {
                let w = any.downcast_mut::<MultiNoticeWidget>().expect("w");
                let notice = MultiNoticeWidget::current_notice(&w.cfg, ctx);
                ctx.set_status(WidgetStatusState::Waiting(notice), false);
            },
        );
    }
    let out = harness.pump_frame(16.6);
    assert!(!out.did_layout);
    assert!(!out.did_paint);
    assert_eq!(harness.window().live_node_count(), nodes_before);

    harness.click_text("Connect Alpha");
    harness.click_text("Pick Symbol");
    harness.click_text("Connections Panel");

    let recorded = harness
        .manager
        .stage()
        .pane_widget_ref::<MultiNoticeWidget>(&pane)
        .expect("w")
        .received
        .borrow()
        .clone();
    assert_eq!(
        recorded,
        vec![
            action_connect_venue(VenueId::Binance),
            ACTION_SELECT_INSTRUMENT,
            ACTION_OPEN_CONNECTION_CENTER,
        ]
    );
    assert_eq!(
        harness.spy.venue_requests(),
        vec![
            VenueHostRequest::Connect(VenueId::Binance),
            VenueHostRequest::OpenConnectionCenter,
        ]
    );
}

#[test]
fn venue_waiting_notice_covers_all_states_and_connect_action_encoding() {
    for venue in VenueId::ALL {
        let id = action_connect_venue(venue);
        assert_eq!(decode_connect_venue(id), Some(venue));
    }
    for invalid in [0u16, 1, 2, 3, 15, 21, u16::MAX] {
        assert_eq!(decode_connect_venue(invalid), None);
    }

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let catalog = i18n_locales::catalog::embedded();
    let lang = LanguageState::new(
        headless.reactive_mut(),
        Translate::new(Arc::clone(&catalog), Locale::En),
    );
    let switch = Some((
        ACTION_SELECT_INSTRUMENT,
        LocalizedText::key("widget.common.switch_instrument"),
    ));

    let unloaded = venue_waiting_notice(
        VenueId::Binance,
        &VenueLoadState::Unloaded,
        false,
        &lang,
        switch.clone(),
    );
    assert_eq!(unloaded.icon, Some(IconName::WifiSlash));
    assert_eq!(unloaded.actions.len(), 2);
    assert_eq!(
        unloaded.actions[0].id,
        action_connect_venue(VenueId::Binance)
    );
    assert_eq!(unloaded.actions[0].tone, ButtonTone::Primary);
    assert_eq!(unloaded.actions[1].id, ACTION_SELECT_INSTRUMENT);
    assert_eq!(unloaded.actions[1].tone, ButtonTone::Secondary);
    assert_eq!(unloaded.title.resolve(&lang), "Binance Disconnected");

    let needs_creds = venue_waiting_notice(
        VenueId::Longbridge,
        &VenueLoadState::Unloaded,
        true,
        &lang,
        switch.clone(),
    );
    assert_eq!(needs_creds.icon, Some(IconName::Lock));
    assert_eq!(needs_creds.actions.len(), 2);
    assert_eq!(needs_creds.actions[0].id, ACTION_CONFIGURE_CREDENTIALS);
    assert_eq!(needs_creds.actions[0].tone, ButtonTone::Primary);
    assert_eq!(needs_creds.actions[1].id, ACTION_SELECT_INSTRUMENT);

    let loading = venue_waiting_notice(
        VenueId::Okx,
        &VenueLoadState::Loading,
        false,
        &lang,
        switch.clone(),
    );
    assert_eq!(loading.icon, Some(IconName::Plug));
    assert_eq!(loading.actions.len(), 1);
    assert_eq!(loading.actions[0].id, ACTION_SELECT_INSTRUMENT);
    assert_eq!(loading.title.resolve(&lang), "Connecting OKX...");

    let loading_no_switch =
        venue_waiting_notice(VenueId::Okx, &VenueLoadState::Loading, false, &lang, None);
    assert!(loading_no_switch.actions.is_empty());

    let failed_creds = venue_waiting_notice(
        VenueId::Longbridge,
        &VenueLoadState::Failed(MarketError::CredentialsRequired(VenueId::Longbridge)),
        false,
        &lang,
        switch.clone(),
    );
    assert_eq!(failed_creds.icon, Some(IconName::Lock));
    assert_eq!(failed_creds.actions[0].id, ACTION_CONFIGURE_CREDENTIALS);

    let failed_net = venue_waiting_notice(
        VenueId::Hyperliquid,
        &VenueLoadState::Failed(MarketError::Network {
            reason: SmolStr::new_static("dns failure"),
            retryable: true,
        }),
        false,
        &lang,
        switch,
    );
    assert_eq!(failed_net.icon, Some(IconName::AlertTriangle));
    assert_eq!(failed_net.actions.len(), 2);
    assert_eq!(
        failed_net.actions[0].id,
        action_connect_venue(VenueId::Hyperliquid)
    );
    assert_eq!(failed_net.actions[0].label.resolve(&lang), "Retry");
    let desc = failed_net
        .description
        .as_ref()
        .expect("desc")
        .resolve(&lang);
    assert!(desc.contains("dns failure"));
    assert!(!desc.contains("%{"));

    let failed_timeout = venue_waiting_notice(
        VenueId::Polymarket,
        &VenueLoadState::Failed(MarketError::Timeout),
        false,
        &lang,
        None,
    );
    let timeout_desc = failed_timeout
        .description
        .as_ref()
        .expect("timeout desc")
        .resolve(&lang);
    assert!(!timeout_desc.is_empty());
    assert!(!timeout_desc.contains("%{"));

    let no_venue = no_venue_connected_notice(&lang);
    assert_eq!(no_venue.actions.len(), 1);
    assert_eq!(no_venue.actions[0].id, ACTION_OPEN_CONNECTION_CENTER);
    assert_eq!(no_venue.title.resolve(&lang), "No Market Connected");
}

#[test]
fn venue_state_tracker_generation_bumps_and_directory_sync() {
    let tracker = VenueStateTracker::new();
    assert_eq!(tracker.generation(), 1);
    assert!(!tracker.needs_credentials(VenueId::Binance));
    assert!(tracker.needs_credentials(VenueId::Longbridge));
    assert!(!tracker.is_loaded(VenueId::Binance));

    assert!(!tracker.set_venue_state(VenueId::Binance, VenueLoadState::Unloaded));
    assert_eq!(tracker.generation(), 1);

    assert!(tracker.set_venue_state(VenueId::Binance, VenueLoadState::Loading));
    assert_eq!(tracker.generation(), 2);
    assert!(!tracker.is_loaded(VenueId::Binance));

    assert!(tracker.set_venue_state(VenueId::Binance, VenueLoadState::Loaded));
    assert_eq!(tracker.generation(), 3);
    assert!(tracker.is_loaded(VenueId::Binance));

    assert!(tracker.set_needs_credentials(VenueId::Longbridge, false));
    assert_eq!(tracker.generation(), 4);
    assert!(!tracker.needs_credentials(VenueId::Longbridge));
    assert!(!tracker.set_needs_credentials(VenueId::Longbridge, false));
    assert_eq!(tracker.generation(), 4);

    let hub = InMemoryMarketHub::new();
    hub.state
        .write()
        .credentials_needed
        .insert(VenueId::Longbridge, true);
    assert!(tracker.sync_from_directory(&hub));
    assert_eq!(tracker.generation(), 5);
    assert!(!tracker.is_loaded(VenueId::Binance));
    assert!(tracker.needs_credentials(VenueId::Longbridge));

    assert!(!tracker.sync_from_directory(&hub));
    assert_eq!(tracker.generation(), 5);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(hub.load(VenueId::Okx)).expect("load okx");
    assert!(tracker.sync_from_directory(&hub));
    assert_eq!(tracker.generation(), 6);
    assert!(tracker.is_loaded(VenueId::Okx));

    rt.block_on(hub.disconnect(VenueId::Okx));
    assert!(tracker.sync_from_directory(&hub));
    assert_eq!(tracker.generation(), 7);
    assert!(!tracker.is_loaded(VenueId::Okx));

    assert_eq!(tracker.bump(), 8);
    assert_eq!(tracker.generation(), 8);
}

#[test]
fn instrument_tabs_routes_surface_actions_tracks_venues_and_preserves_tabs_on_disconnect() {
    let catalog = i18n_locales::catalog::embedded();
    let btc = sel_for(VenueId::Binance, "usd-m-perp", "BTC/USDT:USDT");
    let aapl = sel_for(VenueId::Longbridge, "us", "AAPL/USD");
    let cfg = InstrumentTabsConfig::<DefaultTabConfig>::from_tabs(
        vec![
            InstrumentTabEntry::with_selection(btc, true),
            InstrumentTabEntry::with_selection(aapl.clone(), true),
        ],
        0,
    );

    let mut harness = WidgetHarness::for_widget::<TabbedTestWidget>(catalog, cfg, |_, _, _| {});
    let pane = harness.primary_pane.clone();
    assert_eq!(
        harness.manager.active_referenced_venues(),
        VenueMask::single(VenueId::Binance) | VenueMask::single(VenueId::Longbridge)
    );

    assertions::assert_contains_text(harness.window(), "Binance Disconnected");
    harness.click_a11y(accesskit::Role::Button, "Connect Binance");
    assert_eq!(
        harness.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Binance)]
    );
    harness.spy.clear_venue_requests();

    harness.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    assertions::assert_not_contains_text(harness.window(), "Binance Disconnected");

    let tab_ids = harness
        .manager
        .stage()
        .pane_widget_ref::<TabbedTestWidget>(&pane)
        .expect("w")
        .tabs()
        .tab_ids();
    assert_eq!(tab_ids.len(), 2);

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness.manager.stage_mut().with_pane_widget(
            &pane,
            window,
            reactive,
            &harness.host,
            |any, ctx| {
                any.downcast_mut::<TabbedTestWidget>()
                    .expect("w")
                    .tabs
                    .activate_tab_by_id(&tab_ids[1], &mut TabbedTestBody, ctx);
            },
        );
    }
    harness.pump_frame(16.6);
    assertions::assert_contains_text(harness.window(), "Configure Credentials");
    harness.click_a11y(accesskit::Role::Button, "Configure Credentials");
    assert_eq!(
        harness.spy.venue_requests(),
        vec![VenueHostRequest::ConfigureCredentials(VenueId::Longbridge)]
    );
    harness.spy.clear_venue_requests();

    harness.click_a11y(accesskit::Role::Button, "Switch Instrument");
    assert_eq!(harness.spy.picker_requests().len(), 1);
    assert_eq!(harness.spy.picker_requests()[0].current, Some(aapl));

    harness.trigger_surface_action(&pane, ACTION_OPEN_CONNECTION_CENTER);
    assert_eq!(
        harness.spy.venue_requests(),
        vec![VenueHostRequest::OpenConnectionCenter]
    );

    harness.set_venue_state(VenueId::Binance, VenueLoadState::Unloaded);
    harness.bump_catalog();
    let remaining_tabs = harness
        .manager
        .stage()
        .pane_widget_ref::<TabbedTestWidget>(&pane)
        .expect("w")
        .tabs()
        .tab_count();
    assert_eq!(remaining_tabs, 2);
}

#[test]
fn workspace_manager_active_referenced_venues_tracks_splits_and_switches() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Workspace Referenced Venues",
            LogicalSize::new(px(1200.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
    let catalog = i18n_locales::catalog::embedded();
    let host = WidgetHost::new(
        headless.reactive_mut(),
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        Translate::new(catalog, Locale::En),
    );
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<TabbedTestWidget>()
        .expect("reg tabbed");
    registry
        .register_widget::<MultiNoticeWidget>()
        .expect("reg notice");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };

    let cfg_ws1_a = InstrumentTabsConfig::<DefaultTabConfig>::from_tabs(
        vec![
            InstrumentTabEntry::with_selection(sel_for(VenueId::Binance, "spot", "BTC/USDT"), true),
            InstrumentTabEntry::with_selection(
                sel_for(VenueId::Okx, "swap", "ETH/USDT:USDT"),
                true,
            ),
        ],
        0,
    );
    let cfg_ws1_b = MultiNoticeCfg {
        notice: Some(NoticeChoice::WaitingVenue(VenueId::Longbridge)),
    };
    let cfg_ws2 = InstrumentTabsConfig::<DefaultTabConfig>::single(sel_for(
        VenueId::Hyperliquid,
        "core-perp",
        "HYPE/USDC:USDC",
    ));

    let ws1 = WorkspaceId::new_static("ws-1");
    let ws2 = WorkspaceId::new_static("ws-2");
    let ws3 = WorkspaceId::new_static("ws-3");
    let pane_b_id = PaneId::new_static("p-ws1-b");

    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1.clone(),
                name: SmolStr::new_static("Desk 1"),
                layout: WorkspaceLayout::Split {
                    orientation: SplitOrientation::Horizontal,
                    ratio: SplitRatio::HALF,
                    head: Box::new(WorkspaceLayout::Pane {
                        pane: PaneSpec {
                            id: PaneId::new_static("p-ws1-a"),
                            content: PaneContentSpec::Widget {
                                widget_id: SmolStr::new_static("test.tabbed_venue"),
                                config: Some(
                                    VersionedWidgetConfig::encode(&cfg_ws1_a).expect("encode"),
                                ),
                            },
                            follow_group: None,
                        },
                    }),
                    tail: Box::new(WorkspaceLayout::Pane {
                        pane: PaneSpec {
                            id: pane_b_id.clone(),
                            content: PaneContentSpec::Widget {
                                widget_id: SmolStr::new_static("test.multi_notice"),
                                config: Some(
                                    VersionedWidgetConfig::encode(&cfg_ws1_b).expect("encode"),
                                ),
                            },
                            follow_group: None,
                        },
                    }),
                },
            },
            WorkspaceEntry {
                id: ws2.clone(),
                name: SmolStr::new_static("Desk 2"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: PaneId::new_static("p-ws2"),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("test.tabbed_venue"),
                            config: Some(VersionedWidgetConfig::encode(&cfg_ws2).expect("encode")),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws3.clone(),
                name: SmolStr::new_static("Empty Desk"),
                layout: WorkspaceLayout::single_empty_pane(),
            },
        ],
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

    assert_eq!(
        manager.active_referenced_venues(),
        VenueMask::single(VenueId::Binance)
            | VenueMask::single(VenueId::Okx)
            | VenueMask::single(VenueId::Longbridge)
    );

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.switch_workspace(&ws2, window, reactive, &registry, &host));
    }
    assert_eq!(
        manager.active_referenced_venues(),
        VenueMask::single(VenueId::Hyperliquid)
    );

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.switch_workspace(&ws3, window, reactive, &registry, &host));
    }
    assert_eq!(manager.active_referenced_venues(), VenueMask::EMPTY);

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.switch_workspace(&ws1, window, reactive, &registry, &host));
    }
    assert_eq!(
        manager.active_referenced_venues(),
        VenueMask::single(VenueId::Binance)
            | VenueMask::single(VenueId::Okx)
            | VenueMask::single(VenueId::Longbridge)
    );

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        let p_new = manager
            .split_pane(
                &pane_b_id,
                SplitOrientation::Vertical,
                SplitPlacement::After,
                &mut StageEnv::new(window, reactive, &registry, &host),
            )
            .expect("split");
        let poly_cfg = MultiNoticeCfg {
            notice: Some(NoticeChoice::WaitingVenue(VenueId::Polymarket)),
        };
        assert!(manager.stage_mut().set_pane_content(
            &p_new,
            PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("test.multi_notice"),
                config: Some(VersionedWidgetConfig::encode(&poly_cfg).expect("encode")),
            },
            &mut StageEnv::new(window, reactive, &registry, &host),
            &mut Default::default(),
        ));
    }
    assert_eq!(
        manager.active_referenced_venues(),
        VenueMask::single(VenueId::Binance)
            | VenueMask::single(VenueId::Okx)
            | VenueMask::single(VenueId::Longbridge)
            | VenueMask::single(VenueId::Polymarket)
    );

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.close_pane(&pane_b_id, window, reactive, &host));
    }
    assert_eq!(
        manager.active_referenced_venues(),
        VenueMask::single(VenueId::Binance)
            | VenueMask::single(VenueId::Okx)
            | VenueMask::single(VenueId::Polymarket)
    );
}
