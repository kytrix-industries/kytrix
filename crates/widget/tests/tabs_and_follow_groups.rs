use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use i18n::{I18n, Locale, Translate};
use market_model::{CapabilityId, InstrumentSelection, ListingKey, VenueId, VenueRoute};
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
use widget::prelude::*;

fn test_translate() -> Translate {
    let yaml = "widget:\n  empty:\n    title: Empty\n    hint: Pick\n  tab:\n    new: New\n  mock:\n    candle: Candlestick\n    book: OrderBook\n    perp: PerpStats\n    watch: WatchList\n    news: News\nwindow:\n  pane:\n    select_widget: Select\n    select_instrument: Select instrument\n";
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
fn follow_group_contrast_gate_all_nine_groups() {
    let theme = Theme::from_config(ThemeConfig::default());
    let panel_bg = blend_over(theme.palette.glass_panel, theme.palette.canvas);
    for group in FollowGroup::ALL {
        let colors = follow_group_colors(group);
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
fn multi_tab_active_only_and_preview_slot_follow_semantics() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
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
    registry.register_tabbed::<MockCandle>().expect("candle");
    registry.register_tabbed::<MockPerpOnly>().expect("perp");
    registry.register_widget::<MockWatchList>().expect("watch");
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
    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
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
    registry.register_tabbed::<MockCandle>().expect("candle");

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
    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = headless
        .create_window(
            "Follow Chrome Test",
            LogicalSize::new(px(1200.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
    let store = Arc::new(i18n_locales::load_embedded().expect("locales"));
    let host = WidgetHost::new(
        headless.reactive_mut(),
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        Translate::new(store, Locale::En),
    );
    let mut registry = WidgetRegistry::new();
    registry.register_tabbed::<MockCandle>().expect("candle");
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
                content: PaneContentSpec::TabbedWidget {
                    widget_id: SmolStr::new_static("test.candle"),
                    tabs: vec![],
                    active_tab: 0,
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
        schema_version: 1,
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
        let left_r = w
            .node_geometry(follow_nodes.left_slot)
            .expect("left")
            .world_rect;
        assert!(drag_r.origin.x.0 + drag_r.size.width.0 <= follow_r.origin.x.0 + 0.5);
        assert!(follow_r.origin.x.0 + follow_r.size.width.0 <= left_r.origin.x.0 + 0.5);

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
        let w = headless.window(win).expect("win");
        let ic = w.image_content(follow_nodes.follow_icon).expect("ic");
        assert_eq!(ic.resource_id, expected_icons[idx].resource_id());
        assert_eq!(ic.tint, follow_group_colors(group).foreground);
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
        let add_btn = w
            .children(follow_nodes.left_slot)
            .last()
            .copied()
            .expect("add tab");
        let add_vis = w.visual_style(add_btn).expect("add vis");
        assert!(add_vis.background.is_transparent());
        assert_eq!(add_vis.border.width.0, 0.0);
        assert_eq!(w.tooltip(add_btn), Some("Add instrument tab"));
    }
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
                    follow_group_colors(FollowGroup::ALL[g_idx]).foreground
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
    let split_pop = manager
        .stage()
        .active_popover_root()
        .expect("split menu replaces follow picker");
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
    use parking_lot::{Mutex, RwLock};
    use ui::{
        event::{InputKind, Modifiers, PointerButton},
        math::LogicalPoint,
        resources::ResourceId,
    };
    use widget::{
        pane::venue_brand_icon,
        services::{InstrumentPickerPurpose, InstrumentPickerRequest, PickerHandle},
        test_support::assertions::{
            assert_contained_within, assert_no_visible_text_overlap, assert_non_zero_area,
        },
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = headless
        .create_window(
            "tab-strip-audit",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let dispatcher = Dispatcher::new();
    let mut registry = WidgetRegistry::new();
    registry.register_tabbed::<MockCandle>().expect("candle");

    let catalog_loaded = Arc::new(RwLock::new(false));
    let loaded_fmt = Arc::clone(&catalog_loaded);
    let (host, root) = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        let theme = ThemeSignal::new(reactive, ThemeConfig::default());
        let mut h = WidgetHost::new(
            reactive,
            rt.handle().clone(),
            dispatcher,
            theme,
            test_translate(),
        );
        h.set_instrument_formatter(move |s| {
            if s.listing.symbol.as_str() == "LONG_PREDICTION_TITLE" {
                SmolStr::new_static("Will Bitcoin exceed $250,000 before December 31 2026? (Yes)")
            } else if *loaded_fmt.read() && s.listing.symbol.as_str() == "BTCUSDT" {
                SmolStr::new_static("BTC/USDT:USDT")
            } else {
                s.listing.symbol.clone()
            }
        });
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
        "BTCUSDT",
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
        "AAPL.US",
    ));
    let sel_poly = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Polymarket, "predict"),
        "LONG_PREDICTION_TITLE",
    ));

    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(WorkspaceId::new_static("ws-tabs")),
        entries: vec![WorkspaceEntry {
            id: WorkspaceId::new_static("ws-tabs"),
            name: SmolStr::new_static("Tabs"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: p_id.clone(),
                    content: PaneContentSpec::TabbedWidget {
                        widget_id: SmolStr::new_static("test.candle"),
                        tabs: vec![
                            InstrumentTabSpec {
                                id: t_binance.clone(),
                                selection: Some(sel_binance.clone()),
                                pinned: true,
                                config: None,
                            },
                            InstrumentTabSpec {
                                id: t_okx.clone(),
                                selection: Some(sel_okx.clone()),
                                pinned: true,
                                config: None,
                            },
                            InstrumentTabSpec {
                                id: t_hl.clone(),
                                selection: Some(sel_hl.clone()),
                                pinned: false,
                                config: None,
                            },
                            InstrumentTabSpec {
                                id: t_lb.clone(),
                                selection: Some(sel_lb.clone()),
                                pinned: true,
                                config: None,
                            },
                            InstrumentTabSpec {
                                id: t_poly.clone(),
                                selection: Some(sel_poly.clone()),
                                pinned: true,
                                config: None,
                            },
                            InstrumentTabSpec {
                                id: t_empty.clone(),
                                selection: None,
                                pinned: true,
                                config: None,
                            },
                        ],
                        active_tab: 0,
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
    let chrome = manager.stage().pane_chrome_nodes(&p_id).expect("chrome");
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
        let children = w.children(chrome.left_slot);
        assert_eq!(children.len(), 7);
        for (idx, &pill) in children[..6].iter().enumerate() {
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

    let nodes_before_noop_bump: Vec<NodeId> = headless
        .window(win)
        .expect("win")
        .children(chrome.left_slot)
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
        .children(chrome.left_slot)
        .to_vec();
    assert_eq!(
        nodes_before_noop_bump, nodes_after_noop_bump,
        "unrelated catalog bump must perform zero tab DOM rebuilds"
    );

    *catalog_loaded.write() = true;
    host.catalog.bump();
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager.tick_pending(window, reactive, &registry, &host);
    }
    headless.step_window(win, 16.0).expect("step");
    let headers_after_load = manager
        .stage()
        .pane_tab_headers(&p_id, &host)
        .expect("headers");
    assert_eq!(headers_after_load[0].label, "BTC/USDT:USDT");

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(
            manager
                .stage_mut()
                .activate_tab(&p_id, &t_hl, window, reactive, &host)
        );
    }
    headless.step_window(win, 16.0).expect("step");

    let hl_coins_pt = {
        let w = headless.window(win).expect("win");
        let children = w.children(chrome.left_slot);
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
        assert_eq!(reqs[0].tab_id, Some(t_hl.clone()));
        assert_eq!(reqs[0].current, Some(sel_hl.clone()));
    }
    let headers_after_cancel = manager
        .stage()
        .pane_tab_headers(&p_id, &host)
        .expect("headers");
    assert!(
        !headers_after_cancel[2].pinned,
        "clicking coins on unpinned preview tab without selecting must not pin it"
    );

    let sel_new = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, "spot"),
        "ETH/USDT",
    ));
    *next_selection.lock() = Some(sel_new.clone());
    click_at(&mut headless, &mut manager, hl_coins_pt);
    let headers_after_pick = manager
        .stage()
        .pane_tab_headers(&p_id, &host)
        .expect("headers");
    assert_eq!(headers_after_pick[2].selection, Some(sel_new));
    assert!(headers_after_pick[2].pinned);
    assert_eq!(headers_after_pick[2].label, "ETH/USDT");

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(
            manager
                .stage_mut()
                .activate_tab(&p_id, &t_empty, window, reactive, &host)
        );
    }
    headless.step_window(win, 16.0).expect("step");
    {
        let w = headless.window(win).expect("win");
        let empty_pill = w.children(chrome.left_slot)[5];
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
        assert!(
            manager
                .stage_mut()
                .activate_tab(&p_id, &t_poly, window, reactive, &host)
        );
    }
    headless.step_window(win, 16.0).expect("step");
    {
        let w = headless.window(win).expect("win");
        let poly_pill = w.children(chrome.left_slot)[4];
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
