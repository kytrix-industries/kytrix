use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use app_config::{
    widget::{WidgetConfig, WidgetConfigSchemaVersion},
    workspace::{SplitOrientation, WorkspacesDocument},
};
use i18n::{language::codes::LanguageCode, translate::Translate, translator::types::I18n};
use market_participants_model::{
    identifier::{VenueId, VenueScopeId},
    listing::{
        route::{VenueListingKey, VenueRoute},
        venue::VenueListingId,
    },
    market::selection::InstrumentSelection,
    routing::CapabilityId,
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui_core::{
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    platform::Dispatcher,
    style::LayoutStyle,
    tree::NodeId,
};
use ui_kit::{
    kit::{CanvasRoot, IconName, UiContext},
    theme::{Appearance, Theme, ThemeConfig, ThemeSignal, blend_over, wcag_contrast_ratio},
};
use widget::prelude::*;

fn test_translate() -> Translate {
    let yaml = "widget:\n  empty:\n    title: Empty\n    hint: Pick\n  tab:\n    new: New\n  mock:\n    candle: Candlestick\n    book: OrderBook\n    perp: PerpStats\n    watch: WatchList\n    news: News\nwindow:\n  pane:\n    select_widget: Select\n";
    let i18n = I18n::builder()
        .locale_yaml(LanguageCode::En, yaml)
        .expect("yaml")
        .fallback(LanguageCode::En)
        .build()
        .expect("i18n");
    Translate::new(Rc::new(i18n), LanguageCode::En)
}

fn sel(scope: &str, digit: char) -> InstrumentSelection {
    let raw = format!("listing-id/v1/{}", digit.to_string().repeat(64));
    InstrumentSelection {
        listing: VenueListingKey::new(
            VenueRoute::new(
                VenueId::Binance,
                VenueScopeId::new(scope).expect("valid scope"),
            ),
            VenueListingId::from_identity_value(&raw).expect("valid listing"),
        ),
    }
}

struct ActiveStreamCounter(AtomicUsize);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct TabCfg {
    sanitized_count: u32,
}

impl WidgetConfig for TabCfg {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct MockCandle {
    streaming: bool,
    counter: Option<Arc<ActiveStreamCounter>>,
}

impl InstrumentTabWidget for MockCandle {
    type TabConfig = TabCfg;
    type TabWarm = u64;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.candle"),
        "widget.mock.candle",
        WidgetCategory::Market,
        IconName::Terminal,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(
        CapabilityId::Candlesticks,
    )));

    fn mount_view(_body_slot: NodeId, _toolbar_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        Self {
            streaming: false,
            counter: ctx.host.service::<ActiveStreamCounter>(),
        }
    }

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
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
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
        _tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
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

struct MockPerpOnly;

impl InstrumentTabWidget for MockPerpOnly {
    type TabConfig = TabCfg;
    type TabWarm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.perp_only"),
        "widget.mock.perp",
        WidgetCategory::Derivatives,
        IconName::Sliders,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::TabbedFollow(
        InstrumentCapabilitySpec::new(CapabilityId::OpenInterest)
            .with_kind_filter(InstrumentKindFilter::PerpetualOnly),
    ));

    fn mount_view(_body_slot: NodeId, _toolbar_slot: NodeId, _ctx: &mut WidgetContext<'_>) -> Self {
        Self
    }

    fn accepts_instrument(
        &self,
        selection: &InstrumentSelection,
        _ctx: &WidgetContext<'_>,
    ) -> bool {
        selection.listing.route.scope.as_str().contains("perp")
    }

    fn activate_tab(
        &mut self,
        _tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct WatchCfg {
    entries: Vec<InstrumentSelection>,
}

impl WidgetConfig for WatchCfg {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct MockWatchList {
    config: WatchCfg,
    highlighted: Option<InstrumentSelection>,
}

impl Widget for MockWatchList {
    type Config = WatchCfg;
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.watch_list"),
        "widget.mock.watch",
        WidgetCategory::Market,
        IconName::Eye,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::PublishAndHighlight(
        InstrumentCapabilitySpec::new(CapabilityId::Tickers),
    ));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, _ctx: &mut WidgetContext<'_>) -> Self {
        let mut config = init.config;
        if config.entries.is_empty() {
            config.entries = vec![sel("perp", 'a'), sel("perp", 'b')];
        }
        Self {
            config,
            highlighted: None,
        }
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        _ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        if self.config.entries.contains(selection) {
            self.highlighted = Some(selection.clone());
        } else {
            self.highlighted = None;
        }
        FollowOutcome::Highlighted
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
fn follow_group_contrast_gate_dark_and_light_all_nine_groups() {
    for appearance in [Appearance::Dark, Appearance::Light] {
        let theme = Theme::from_config(ThemeConfig {
            appearance,
            ..Default::default()
        });
        let panel_bg = blend_over(theme.palette.glass_panel, theme.palette.canvas);
        for group in FollowGroup::ALL {
            let colors = follow_group_colors(group, appearance);
            let pill_bg = blend_over(colors.background, panel_bg);
            let ratio = wcag_contrast_ratio(colors.foreground, pill_bg);
            assert!(
                ratio >= 4.5,
                "follow group {} in {:?} failed contrast: {ratio:.2}",
                group.number(),
                appearance
            );
        }
    }
}

#[test]
fn multi_tab_active_only_and_preview_slot_follow_semantics() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "Follow Test",
            LogicalSize::new(px(1280.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = ThemeSignal::new(
        &mut headless.app.reactive,
        ThemeConfig {
            appearance: Appearance::Dark,
            ..Default::default()
        },
    );
    let host = WidgetHost::new(
        &mut headless.app.reactive,
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        test_translate(),
    );
    let streams = Arc::new(ActiveStreamCounter(AtomicUsize::new(0)));
    host.services.insert(Arc::clone(&streams));

    let mut registry = WidgetRegistry::new();
    registry.register_tabbed::<MockCandle>().expect("candle");
    registry.register_tabbed::<MockPerpOnly>().expect("perp");
    registry.register_widget::<MockWatchList>().expect("watch");
    registry.register_widget::<MockNews>().expect("news");

    let canvas = {
        let th = host.current_theme(&headless.app.reactive);
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("win");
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
        (&p_watch, WidgetId::new_static("test.watch_list")),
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

    for pid in [&p_candle_a, &p_candle_b, &p_perp] {
        let initial_tab = manager.stage().pane_tab_headers(pid, &host).expect("tabs")[0]
            .id
            .clone();
        assert!(manager.stage_mut().replace_tab_selection(
            pid,
            &initial_tab,
            btc.clone(),
            window,
            reactive,
            &host,
        ));
    }
    let a_eth_tab = manager
        .stage_mut()
        .add_tab(
            &p_candle_a,
            Some(eth.clone()),
            true,
            window,
            reactive,
            &host,
        )
        .expect("a eth");
    let b_btc_tab = manager
        .stage()
        .pane_tab_headers(&p_candle_b, &host)
        .expect("b tabs")[0]
        .id
        .clone();
    let _b_eth_tab = manager
        .stage_mut()
        .add_tab(
            &p_candle_b,
            Some(eth.clone()),
            true,
            window,
            reactive,
            &host,
        )
        .expect("b eth");
    assert!(
        manager
            .stage_mut()
            .activate_tab(&p_candle_b, &b_btc_tab, window, reactive, &host)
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
        .pane_tab_headers(&p_candle_a, &host)
        .expect("a tabs")[0]
        .id
        .clone();
    assert!(
        manager
            .stage_mut()
            .activate_tab(&p_candle_a, &a_btc_tab, window, reactive, &host)
    );
    assert!(
        manager
            .stage_mut()
            .activate_tab(&p_candle_a, &a_eth_tab, window, reactive, &host)
    );

    let b_tabs = manager
        .stage()
        .pane_tab_headers(&p_candle_b, &host)
        .expect("b tabs");
    assert_eq!(b_tabs.len(), 2);
    assert!(
        b_tabs
            .iter()
            .any(|t| t.active && t.selection == Some(eth.clone()))
    );
    assert_eq!(streams.0.load(Ordering::SeqCst), 2);

    let wl = manager
        .stage()
        .pane_widget_ref::<MockWatchList>(&p_watch)
        .expect("watch list");
    assert_eq!(wl.highlighted, Some(eth.clone()));
    assert_eq!(wl.config.entries.len(), 2);

    let _a_sol_tab = manager
        .stage_mut()
        .add_tab(
            &p_candle_a,
            Some(sol.clone()),
            true,
            window,
            reactive,
            &host,
        )
        .expect("a sol");
    let b_tabs_after_sol = manager
        .stage()
        .pane_tab_headers(&p_candle_b, &host)
        .expect("b tabs");
    assert_eq!(b_tabs_after_sol.len(), 3);
    let preview = b_tabs_after_sol
        .iter()
        .find(|t| t.active)
        .expect("active preview");
    assert_eq!(preview.selection, Some(sol.clone()));
    assert!(!preview.pinned);

    for next_sym in [&avax, &doge] {
        manager
            .stage_mut()
            .with_pane_widget(&p_watch, window, reactive, &host, |_w, ctx| {
                ctx.publish_follow(next_sym.clone());
            });
    }
    let b_tabs_after_browse = manager
        .stage()
        .pane_tab_headers(&p_candle_b, &host)
        .expect("b tabs");
    assert_eq!(b_tabs_after_browse.len(), 3);
    let doge_tab = b_tabs_after_browse
        .iter()
        .find(|t| t.active)
        .expect("doge tab");
    assert_eq!(doge_tab.selection, Some(doge.clone()));
    assert!(!doge_tab.pinned);

    let doge_tab_id = doge_tab.id.clone();
    assert!(
        manager
            .stage_mut()
            .pin_tab(&p_candle_b, &doge_tab_id, window, reactive, &host)
    );
    manager
        .stage_mut()
        .with_pane_widget(&p_watch, window, reactive, &host, |_w, ctx| {
            ctx.publish_follow(link.clone());
        });
    let b_tabs_after_pin = manager
        .stage()
        .pane_tab_headers(&p_candle_b, &host)
        .expect("b tabs");
    assert_eq!(b_tabs_after_pin.len(), 4);
    assert!(
        b_tabs_after_pin
            .iter()
            .any(|t| t.selection == Some(doge.clone()) && t.pinned)
    );
    assert!(
        b_tabs_after_pin
            .iter()
            .any(|t| t.selection == Some(link.clone()) && !t.pinned && t.active)
    );

    let perp_before_spot = manager
        .stage()
        .pane_tab_headers(&p_perp, &host)
        .expect("perp tabs");
    manager
        .stage_mut()
        .with_pane_widget(&p_watch, window, reactive, &host, |_w, ctx| {
            ctx.publish_follow(btc_spot.clone());
        });
    let perp_after_spot = manager
        .stage()
        .pane_tab_headers(&p_perp, &host)
        .expect("perp tabs");
    assert_eq!(perp_before_spot, perp_after_spot);

    let b_before_blank = manager
        .stage()
        .pane_tab_headers(&p_candle_b, &host)
        .expect("b tabs");
    let _blank = manager
        .stage_mut()
        .add_tab(&p_candle_a, None, true, window, reactive, &host);
    let b_after_blank = manager
        .stage()
        .pane_tab_headers(&p_candle_b, &host)
        .expect("b tabs");
    assert_eq!(b_before_blank, b_after_blank);

    let wl_final = manager
        .stage()
        .pane_widget_ref::<MockWatchList>(&p_watch)
        .expect("watch");
    assert_eq!(wl_final.config.entries.len(), 2);
}

#[test]
fn follow_groups_are_strictly_scoped_to_their_own_workspace() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "Workspace Scope Test",
            LogicalSize::new(px(1200.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = ThemeSignal::new(
        &mut headless.app.reactive,
        ThemeConfig {
            appearance: Appearance::Dark,
            ..Default::default()
        },
    );
    let host = WidgetHost::new(
        &mut headless.app.reactive,
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        test_translate(),
    );
    let mut registry = WidgetRegistry::new();
    registry.register_tabbed::<MockCandle>().expect("candle");

    let canvas = {
        let th = host.current_theme(&headless.app.reactive);
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("win");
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
    let t1 = manager.stage().pane_tab_headers(&p1, &host).expect("t1")[0]
        .id
        .clone();
    let btc = sel("perp", 'a');
    let sol = sel("perp", 'c');
    assert!(manager.stage_mut().replace_tab_selection(
        &p1,
        &t1,
        btc.clone(),
        window,
        reactive,
        &host
    ));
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
    let t2 = manager.stage().pane_tab_headers(&p2, &host).expect("t2")[0]
        .id
        .clone();
    assert!(manager.stage_mut().replace_tab_selection(
        &p2,
        &t2,
        sol.clone(),
        window,
        reactive,
        &host
    ));
    assert_eq!(
        manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1),
        Some(&sol)
    );

    assert!(manager.switch_workspace(&ws1, window, reactive, &registry, &host));
    let p1_tabs = manager.stage().pane_tab_headers(&p1, &host).expect("p1");
    assert_eq!(p1_tabs[0].selection, Some(btc.clone()));
    assert_eq!(
        manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1),
        Some(&btc)
    );
}
