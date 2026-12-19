use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use data_core::stream::{StreamCloseReason, StreamState};
use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentSelection, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    venue::{
        BINANCE_SPOT, HYPERLIQUID_CORE_PERP, LONGBRIDGE_US, ScopeDescriptor, VenueId, VenueMask,
        VenueRoute,
    },
};
use parking_lot::Mutex;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    color::Color,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::Cursor,
    text::shaper::TextAlign,
    theme::MarketColorScheme,
};
use widget::{
    contract::Widget,
    follow::FollowOutcome,
    headless::{
        assertions::{
            assert_contained_within, assert_contains_text, assert_has_a11y_role,
            assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
            assert_region_changed, assert_region_non_uniform, find_node_by_a11y, find_node_by_text,
            region_diff_ratio,
        },
        harness::WidgetHarness,
    },
    pane::workspace::StageEnv,
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::VenueHostRequest,
    status::ACTION_OPEN_CONNECTION_CENTER,
    warm_cache::WorkspaceWarmCache,
};
use widget_watchlist::{
    config::{
        MAX_WATCHLIST_ENTRIES, MAX_WATCHLISTS, SortDirection, WatchlistConfig,
        WatchlistGroupConfig, WatchlistSort, WatchlistSortColumn,
    },
    engine::{ActiveMarketWindow, FilterPolarity},
    view::{RANGE_TRACK_WIDTH_PX, WatchColumn, WidthTier},
    widget::WatchlistWidget,
};

use crate::common::{
    FakeMarketRig, FollowSpyConfig, FollowSpyShared, FollowSpyWidget, TickerSpec,
    assert_no_legacy_filter_controls, assert_no_row_selection, assert_toolbar_layout_aligned, dec,
    decode_saved_watchlist_config, drag_wl_scrollbar, make_ticker, make_ticker_spec, perp_entry,
    primary_command_modifier, register_rig, right_click, spot_entry, us_entry,
};

#[test]
fn waiting_state_catalog_load_and_terminal_pruning_across_all_tabs() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&route, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();

    let cfg = WatchlistConfig {
        lists: vec![
            WatchlistGroupConfig {
                id: SmolStr::new_static("l1"),
                name: SmolStr::new_static("Main"),
                entries: vec![btc_key.clone(), eth_key.clone()],
                pinned: vec![eth_key.clone()],
                sort: None,
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("l2"),
                name: SmolStr::new_static("Secondary"),
                entries: vec![eth_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("l1"),
    };

    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    assert_contains_text(harness.window(), "Binance Disconnected");
    assert_contains_text(harness.window(), "Connect Binance");

    let rig = rig_slot.lock().clone().expect("rig");
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "65000",
            "1000",
            Some("65000000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(eth_key, Some(1), "3000", "3200", "2000", Some("6400000")),
    );
    rig.load_binance(vec![btc.clone(), eth.clone()]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        let t = h.visible_texts();
        t.iter().any(|s| s.contains("65,000")) && t.iter().any(|s| s.contains("3,200"))
    });
    assert_contains_text(harness.window(), "BTC/USDT");
    assert_not_contains_text(harness.window(), "BTCUSDT");

    let mut delisted_eth = eth;
    delisted_eth.status = ListingStatus::Expired;
    rig.load_binance(vec![btc, delisted_eth]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        !h.visible_texts().iter().any(|s| s.contains("ETH/USDT"))
    });
    let saved = decode_saved_watchlist_config(&harness);
    assert_eq!(saved.lists[0].entries, vec![btc_key]);
    assert!(saved.lists[0].pinned.is_empty());
    assert!(saved.lists[1].entries.is_empty());
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn multi_tab_lifecycle_shared_single_subscription_and_instant_switch() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&route, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();

    let cfg = WatchlistConfig {
        lists: vec![
            WatchlistGroupConfig {
                id: SmolStr::new_static("main"),
                name: SmolStr::new_static("Core"),
                entries: vec![btc_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("watch"),
                name: SmolStr::new_static("Watch"),
                entries: vec![btc_key.clone(), eth_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("main"),
    };

    let btc_s = btc;
    let eth_s = eth;
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "60000",
                    "64000",
                    "500",
                    Some("32000000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "3000",
                    "3100",
                    "1200",
                    Some("3720000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("64,000"))
    });
    let rig = rig_slot.lock().clone().expect("rig");
    assert_eq!(rig.subscribe_count(&btc_key), 1);
    assert_eq!(rig.subscribe_count(&eth_key), 1);

    rig.push_ticker(
        &eth_key,
        make_ticker(
            eth_key.clone(),
            Some(5),
            "3000",
            "3450",
            "1500",
            Some("5175000"),
        ),
    );
    harness.pump_frames(4, 16.6);

    let tab1 = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .tab_node(1)
        .expect("tab 1");
    harness.click_node(tab1);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("3,450"))
    });
    assert_contains_text(harness.window(), "3,450");
    assert_contains_text(harness.window(), "ETH/USDT");
    assert_eq!(rig.subscribe_count(&btc_key), 1);
    assert_eq!(rig.subscribe_count(&eth_key), 1);

    let new_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .new_list_btn_node();
    harness.click_node(new_btn);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.list_count(), 3);
        assert_eq!(wl.active_list_index(), 2);
    }

    let tab2 = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .tab_node(2)
        .expect("tab 2");
    let tab2_rect = harness.rect_of(tab2);
    right_click(
        &mut harness,
        tab2_rect.origin.x.value() + tab2_rect.size.width.value() * 0.5,
        tab2_rect.origin.y.value() + tab2_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Rename list");
    harness.pump_frames(2, 16.6);
    harness.key_tap(KeyCode::KeyA, primary_command_modifier());
    harness.type_text("Momentum");
    harness.key_tap(KeyCode::Enter, Modifiers::empty());
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Momentum");

    let tab2_rect = harness.rect_of(tab2);
    right_click(
        &mut harness,
        tab2_rect.origin.x.value() + tab2_rect.size.width.value() * 0.5,
        tab2_rect.origin.y.value() + tab2_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Delete list");
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.list_count(), 2);
    }
}

#[test]
fn cross_market_smart_headers_and_unloaded_route_handling() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let lb_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let aapl = us_entry(&lb_route, "AAPL.US", "Apple Inc.");

    let cfg = WatchlistConfig {
        lists: vec![
            WatchlistGroupConfig {
                id: SmolStr::new_static("crypto"),
                name: SmolStr::new_static("Crypto"),
                entries: vec![btc.key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("us"),
                name: SmolStr::new_static("US"),
                entries: vec![aapl.key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("mixed"),
                name: SmolStr::new_static("Mixed"),
                entries: vec![btc.key.clone(), aapl.key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("crypto"),
    };

    let btc_s = btc;
    let aapl_s = aapl.clone();
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "60000",
                    "64000",
                    "500",
                    Some("32000000"),
                ),
            );
            rig.set_fetch_ok(
                aapl_s.key.clone(),
                make_ticker(
                    aapl_s.key.clone(),
                    Some(1),
                    "180.00",
                    "185.50",
                    "12000",
                    Some("2226000"),
                ),
            );
            rig.load_binance(vec![btc_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("64,000"))
    });
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .active_window(),
        ActiveMarketWindow::AllContinuous
    );
    assert_contains_text(harness.window(), "24h Chg");
    assert_contains_text(harness.window(), "24h %");
    let chg_hdr = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .header_col_node(WatchColumn::Change);
    assert!(
        harness
            .window()
            .resolve_tooltip(chg_hdr)
            .expect("24h change tooltip")
            .text
            .starts_with("24h Change\n")
    );

    let tab_mixed = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .tab_node(2)
        .expect("tab mixed");
    harness.click_node(tab_mixed);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .active_window(),
        ActiveMarketWindow::Mixed
    );
    assert_contains_text(harness.window(), "Longbridge is not loaded");
    assert_contains_text(harness.window(), "AAPL/USD");
    assert_not_contains_text(harness.window(), "AAPL.US");
    assert_not_contains_text(harness.window(), "24h Chg");
    assert_contains_text(harness.window(), "Chg%");

    let rig = rig_slot.lock().clone().expect("rig");
    rig.load_longbridge(vec![aapl]);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("185.50"))
    });
    assert_not_contains_text(harness.window(), "Longbridge is not loaded");
    assert_contains_text(harness.window(), "AAPL/USD");
    assert_not_contains_text(harness.window(), "AAPL.US");

    let tab_us = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .tab_node(1)
        .expect("tab us");
    harness.click_node(tab_us);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .active_window(),
        ActiveMarketWindow::AllUsSession
    );
    assert_contains_text(harness.window(), "1D Chg");
    assert_contains_text(harness.window(), "1D %");
    assert!(
        harness
            .window()
            .resolve_tooltip(chg_hdr)
            .expect("us change tooltip")
            .text
            .starts_with("Session Change\n")
    );
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn responsive_width_tiers_and_multi_dpr_column_alignment() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let btc_s = btc.clone();
    let eth_s = eth.clone();

    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        WatchlistConfig::from_entries(vec![btc.key, eth.key]),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker_spec(
                    btc_s.key.clone(),
                    TickerSpec {
                        monotonic_id: Some(1),
                        open: "60000.00",
                        high: Some("66000.00"),
                        low: Some("59000.00"),
                        last: "65123.40",
                        volume: "1250",
                        quote_volume: Some("81404250"),
                        mark_price: None,
                        index_price: None,
                        ts_ms: 1_700_000_000_000,
                    },
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker_spec(
                    eth_s.key.clone(),
                    TickerSpec {
                        monotonic_id: Some(1),
                        open: "3200.00",
                        high: Some("3300.00"),
                        low: Some("3050.00"),
                        last: "3120.50",
                        volume: "9800",
                        quote_volume: Some("30580900"),
                        mark_price: None,
                        index_price: None,
                        ts_ms: 1_700_000_000_000,
                    },
                ),
            );
            rig.load_binance(vec![btc_s, eth_s]);
            register_rig(services, &rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("65,123.40"))
    });

    let cases = [
        (360.0_f32, WidthTier::Narrow),
        (520.0_f32, WidthTier::Medium),
        (740.0_f32, WidthTier::Wide),
        (960.0_f32, WidthTier::UltraWide),
    ];

    for dpr in [1.0_f32, 1.25, 1.5, 2.0] {
        for (width, expected_tier) in cases {
            harness.headless.resize_window(
                harness.win,
                LogicalSize::new(px(width), px(520.0)),
                ScaleFactor::new(dpr),
            );
            harness.pump_frames(4, 16.6);
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                .expect("wl");
            assert_eq!(
                wl.active_width_tier(),
                expected_tier,
                "width={width} dpr={dpr}"
            );

            for col in WatchColumn::ALL {
                let hdr_rect = harness.rect_of(wl.header_col_node(col));
                let cell_rect = harness.rect_of(wl.row_cell_node(0, col).expect("row 0 cell"));
                if expected_tier.shows_column(col) {
                    assert!(
                        hdr_rect.size.width.value() > 1.0 && cell_rect.size.width.value() > 1.0,
                        "expected visible col {col:?} at width={width} dpr={dpr}"
                    );
                    let left_diff = (hdr_rect.origin.x.value() - cell_rect.origin.x.value()).abs();
                    let hdr_right = hdr_rect.origin.x.value() + hdr_rect.size.width.value();
                    let cell_right = cell_rect.origin.x.value() + cell_rect.size.width.value();
                    let right_diff = (hdr_right - cell_right).abs();
                    assert!(
                        left_diff <= 1.0 && right_diff <= 1.0,
                        "col {col:?} misaligned at width={width} dpr={dpr}: hdr={hdr_rect:?} cell={cell_rect:?}"
                    );
                } else {
                    assert!(
                        cell_rect.size.width.value() <= 0.1,
                        "expected hidden col {col:?} at width={width} dpr={dpr}"
                    );
                }
            }
            assert_no_visible_text_overlap(harness.window());
        }
    }
}

#[test]
fn hover_and_high_freq_ticks_never_block_click_publish_follow() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchlistWidget>()
        .expect("register watchlist");
    registry
        .register_widget::<FollowSpyWidget>()
        .expect("register follow spy");

    let watch_pane_id = PaneId::generate();
    let spy_pane_id = PaneId::generate();
    let group_1 = FollowGroup::new(1).expect("follow group 1");
    let encoded_cfg = VersionedWidgetConfig::encode(&WatchlistConfig::from_entries(vec![
        btc_key.clone(),
        eth_key.clone(),
    ]))
    .expect("encode watchlist config");
    let spy_cfg = VersionedWidgetConfig::encode(&FollowSpyConfig).expect("encode spy config");

    let ws_id = WorkspaceId::generate();
    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("StressFollow"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.75).expect("split ratio"),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: watch_pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.watchlist"),
                            config: Some(encoded_cfg),
                        },
                        follow_group: Some(group_1),
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: spy_pane_id,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.test_follow_spy"),
                            config: Some(spy_cfg),
                        },
                        follow_group: Some(group_1),
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let spy_shared = Arc::new(FollowSpyShared::new());
    let spy_for_setup = Arc::clone(&spy_shared);
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let btc_s = btc;
    let eth_s = eth;

    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "60000",
                    "65000",
                    "1000",
                    Some("65000000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "3000",
                    "3200",
                    "4000",
                    Some("12800000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s]);
            register_rig(services, &rig);
            services.insert(spy_for_setup);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let t = h.visible_texts();
        t.iter().any(|s| s.contains("65,000")) && t.iter().any(|s| s.contains("3,200"))
    });
    assert_contains_text(harness.window(), "BTC/USDT");
    assert_not_contains_text(harness.window(), "BTCUSDT");
    harness.pump_until_idle(60);

    let rig = rig_slot.lock().clone().expect("rig");
    let baseline_nodes = harness.dom_nodes().len();

    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&watch_pane_id)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    let row1_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&watch_pane_id)
            .expect("wl");
        harness.rect_of(wl.row_node(1).expect("row 1"))
    };

    let click_x = row0_rect.origin.x.value() + 80.0;
    let row0_y = row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5;
    let row1_y = row1_rect.origin.y.value() + row1_rect.size.height.value() * 0.5;

    let mut seq = 10_i64;
    let mut hovered_nodes = None;
    for round in 0..8 {
        let (target_y, expected_key) = if round % 2 == 0 {
            (row0_y, btc_key.clone())
        } else {
            (row1_y, eth_key.clone())
        };
        let pos = LogicalPoint::new(px(click_x), px(target_y));
        harness.hover(click_x, target_y);
        for _ in 0..3 {
            seq += 1;
            rig.push_ticker(
                &btc_key,
                make_ticker(
                    btc_key.clone(),
                    Some(seq),
                    "60000",
                    &format!("{}", 65000 + (seq % 15)),
                    "1000",
                    Some("65000000"),
                ),
            );
            rig.push_ticker(
                &eth_key,
                make_ticker(
                    eth_key.clone(),
                    Some(seq),
                    "3000",
                    &format!("{}", 3200 + (seq % 9)),
                    "4000",
                    Some("12800000"),
                ),
            );
            harness.pump_frame(16.6);
        }

        harness.headless.inject_input(
            harness.win,
            InputKind::PointerDown {
                position: pos,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        seq += 1;
        rig.push_ticker(
            &btc_key,
            make_ticker(
                btc_key.clone(),
                Some(seq),
                "60000",
                &format!("{}", 65100 + seq),
                "1050",
                Some("68000000"),
            ),
        );
        harness.pump_frame(16.6);

        harness.headless.inject_input(
            harness.win,
            InputKind::PointerUp {
                position: pos,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        harness.pump_until_idle(80);

        assert_eq!(
            harness
                .manager
                .stage()
                .follow_hub()
                .current_selection(group_1),
            Some(&InstrumentSelection::new(expected_key)),
            "click failed on round {round}"
        );
        let expected_nodes = *hovered_nodes.get_or_insert_with(|| harness.dom_nodes().len());
        assert_eq!(harness.dom_nodes().len(), expected_nodes);
    }

    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);
    assert_eq!(harness.dom_nodes().len(), baseline_nodes);

    assert_eq!(spy_shared.received_count.load(Ordering::Acquire), 8);
}

#[test]
fn publish_only_follow_contract_no_selection_and_no_keyboard_shortcuts() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let sol = spot_entry(&binance_route, "SOL", "USDT", "SOLUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    let sol_key = sol.key.clone();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchlistWidget>()
        .expect("register watchlist");
    registry
        .register_widget::<FollowSpyWidget>()
        .expect("register follow spy");

    let watch_pane_id = PaneId::generate();
    let spy_pane_id = PaneId::generate();
    let group_1 = FollowGroup::new(1).expect("follow group 1");
    let encoded_cfg = VersionedWidgetConfig::encode(&WatchlistConfig::from_entries(vec![
        btc_key.clone(),
        eth_key.clone(),
        sol_key.clone(),
    ]))
    .expect("encode watchlist config");
    let spy_cfg = VersionedWidgetConfig::encode(&FollowSpyConfig).expect("encode spy config");

    let ws_id = WorkspaceId::generate();
    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PublishOnly"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.75).expect("ratio"),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: watch_pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.watchlist"),
                            config: Some(encoded_cfg),
                        },
                        follow_group: Some(group_1),
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: spy_pane_id,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.test_follow_spy"),
                            config: Some(spy_cfg),
                        },
                        follow_group: Some(group_1),
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let spy_shared = Arc::new(FollowSpyShared::new());
    let spy_for_setup = Arc::clone(&spy_shared);
    let btc_s = btc;
    let eth_s = eth;
    let sol_s = sol;

    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "60000",
                    "65000",
                    "1000",
                    Some("65000000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "3000",
                    "3200",
                    "4000",
                    Some("12800000"),
                ),
            );
            rig.set_fetch_ok(
                sol_s.key.clone(),
                make_ticker(
                    sol_s.key.clone(),
                    Some(1),
                    "140",
                    "150",
                    "8000",
                    Some("1200000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s, sol_s]);
            register_rig(services, &rig);
            services.insert(spy_for_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("65,000"))
    });
    harness.pump_until_idle(60);

    let table_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&watch_pane_id)
            .expect("wl");
        harness.rect_of(wl.table_slot_node())
    };
    let idle_img = harness.readback();

    harness.click_text("BTC/USDT");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        spy_shared.received.lock().last(),
        Some(&InstrumentSelection::new(btc_key.clone()))
    );
    assert_no_row_selection(&harness, &watch_pane_id);

    harness.hover(4.0, 4.0);
    harness.pump_until_idle(30);
    let after_leave_img = harness.readback();
    assert_eq!(
        region_diff_ratio(&idle_img, &after_leave_img, table_rect, 0),
        0.0,
        "clicking a row must not leave any persistent selection highlight after pointer leaves"
    );

    *spy_shared.outbound.lock() = Some(InstrumentSelection::new(sol_key.clone()));
    harness.pump_frames(3, 16.6);
    assert_no_row_selection(&harness, &watch_pane_id);

    let direct_outcome = {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness
            .manager
            .stage_mut()
            .with_pane_widget(
                &watch_pane_id,
                window,
                reactive,
                &harness.host,
                |any, ctx| {
                    let widget = any
                        .downcast_mut::<WatchlistWidget>()
                        .expect("watchlist widget");
                    widget.on_follow_instrument(&InstrumentSelection::new(eth_key.clone()), ctx)
                },
            )
            .expect("with_pane_widget")
    };
    assert_eq!(direct_outcome, FollowOutcome::Ignored);

    let received_before_keys = spy_shared.received_count.load(Ordering::Acquire);
    for (code, mods) in [
        (KeyCode::ArrowDown, Modifiers::empty()),
        (KeyCode::ArrowUp, Modifiers::empty()),
        (KeyCode::Delete, Modifiers::empty()),
        (KeyCode::Backspace, Modifiers::empty()),
        (KeyCode::KeyF, primary_command_modifier()),
        (KeyCode::Slash, Modifiers::empty()),
        (KeyCode::Escape, Modifiers::empty()),
    ] {
        harness.key_tap(code, mods);
        harness.pump_until_idle(20);
    }
    assert_eq!(
        spy_shared.received_count.load(Ordering::Acquire),
        received_before_keys
    );
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&watch_pane_id)
            .expect("wl");
        assert_eq!(wl.projected_keys(), vec![btc_key, eth_key, sol_key]);
        assert_eq!(wl.polarity(), FilterPolarity::All);
        assert!(harness.window().focused_node().is_none());
    }
    assert_no_legacy_filter_controls(&harness);
}

#[test]
fn sorting_three_state_hover_freeze_and_500ms_throttle() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&route, "ETH", "USDT", "ETHUSDT");
    let sol = spot_entry(&route, "SOL", "USDT", "SOLUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    let sol_key = sol.key.clone();
    let btc_s = btc;
    let eth_s = eth;
    let sol_s = sol;

    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        WatchlistConfig::from_entries(vec![btc_key.clone(), eth_key.clone(), sol_key.clone()]),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "100",
                    "105",
                    "1000",
                    Some("105000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "100",
                    "110",
                    "1000",
                    Some("110000"),
                ),
            );
            rig.set_fetch_ok(
                sol_s.key.clone(),
                make_ticker(
                    sol_s.key.clone(),
                    Some(1),
                    "100",
                    "101",
                    "1000",
                    Some("101000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s, sol_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("+10.00%"))
    });

    let pct_hdr = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .header_col_node(WatchColumn::ChangePercent);

    harness.click_node(pct_hdr);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(
            wl.active_sort(),
            Some(WatchlistSort::new(
                WatchlistSortColumn::ChangePercent,
                SortDirection::Desc
            ))
        );
        assert_eq!(
            wl.projected_keys(),
            vec![eth_key.clone(), btc_key.clone(), sol_key.clone()]
        );
    }

    let table_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.table_slot_node())
    };
    harness.hover(
        table_rect.origin.x.value() + 60.0,
        table_rect.origin.y.value() + 12.0,
    );
    harness.pump_frames(2, 16.6);

    let rig = rig_slot.lock().clone().expect("rig");
    rig.push_ticker(
        &sol_key,
        make_ticker(
            sol_key.clone(),
            Some(2),
            "100",
            "125",
            "1500",
            Some("187500"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("+25.00%"))
    });
    harness.pump_frames(40, 20.0);

    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(
            wl.projected_keys(),
            vec![eth_key.clone(), btc_key.clone(), sol_key.clone()]
        );
    }

    harness.hover(5.0, 5.0);
    harness.pump_frames(3, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(
            wl.projected_keys(),
            vec![sol_key.clone(), eth_key.clone(), btc_key.clone()]
        );
    }

    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(3),
            "100",
            "150",
            "1800",
            Some("270000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("+50.00%"))
    });
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(
            wl.projected_keys(),
            vec![sol_key.clone(), eth_key.clone(), btc_key.clone()]
        );
    }
    harness.pump_frames(32, 20.0);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(
            wl.projected_keys(),
            vec![btc_key.clone(), sol_key.clone(), eth_key.clone()]
        );
    }

    harness.click_node(pct_hdr);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .active_sort(),
        Some(WatchlistSort::new(
            WatchlistSortColumn::ChangePercent,
            SortDirection::Asc
        ))
    );

    harness.click_node(pct_hdr);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .active_sort(),
        None
    );
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys(),
        vec![btc_key, eth_key, sol_key]
    );
}

#[test]
fn pinning_polarity_filter_and_drag_reorder() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let hype = perp_entry(&hl_route, "HYPE", "USDC", "USDC", "HYPE");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    let hype_key = hype.key.clone();
    let btc_s = btc;
    let eth_s = eth;
    let hype_s = hype;

    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        WatchlistConfig::from_entries(vec![btc_key.clone(), eth_key.clone(), hype_key.clone()]),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "100",
                    "110",
                    "1000",
                    Some("110000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "100",
                    "95",
                    "1000",
                    Some("95000"),
                ),
            );
            rig.set_fetch_ok(
                hype_s.key.clone(),
                make_ticker(
                    hype_s.key.clone(),
                    Some(1),
                    "100",
                    "102",
                    "1000",
                    Some("102000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s]);
            rig.load_hyperliquid(vec![hype_s]);
            register_rig(services, &rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|s| s.contains("HYPE/USDC:USDC"))
    });

    let row2_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(2).expect("row 2"))
    };
    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    harness.hover(
        row2_rect.origin.x.value() + 60.0,
        row2_rect.origin.y.value() + row2_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    let drag_x = row2_rect.origin.x.value() + 8.0;
    let drag_from_y = row2_rect.origin.y.value() + row2_rect.size.height.value() * 0.5;
    let drag_to_y = row0_rect.origin.y.value() + 4.0;
    harness.drag((drag_x, drag_from_y), (drag_x, drag_to_y), 6);
    harness.pump_frames(3, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys(),
        vec![hype_key.clone(), btc_key.clone(), eth_key.clone()]
    );

    right_click(
        &mut harness,
        row2_rect.origin.x.value() + 60.0,
        row2_rect.origin.y.value() + row2_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Pin to top");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys()[0],
        eth_key
    );

    let pct_hdr = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .header_col_node(WatchColumn::ChangePercent);
    harness.click_node(pct_hdr);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys(),
        vec![eth_key.clone(), btc_key.clone(), hype_key.clone()]
    );

    let up_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .polarity_btn_node(FilterPolarity::UpOnly);
    harness.click_node(up_btn);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.projected_keys(), vec![btc_key.clone(), hype_key.clone()]);
        assert_eq!(wl.polarity(), FilterPolarity::UpOnly);
    }

    let pct_hdr = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .header_col_node(WatchColumn::ChangePercent);
    harness.click_node(pct_hdr);
    harness.pump_frames(2, 16.6);
    harness.click_node(pct_hdr);
    harness.pump_frames(2, 16.6);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .active_sort()
            .is_none()
    );

    let filtered_row0 = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    harness.hover(
        filtered_row0.origin.x.value() + 60.0,
        filtered_row0.origin.y.value() + filtered_row0.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        let handle_op = harness
            .window()
            .visual_style(wl.hover_drag_handle_node())
            .map_or(0.0, |v| v.opacity);
        assert!(
            handle_op < 0.01,
            "drag handle must be hidden while polarity filter is active"
        );
    }

    let down_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .polarity_btn_node(FilterPolarity::DownOnly);
    harness.click_node(down_btn);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys(),
        vec![eth_key.clone()]
    );

    let all_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .polarity_btn_node(FilterPolarity::All);
    harness.click_node(all_btn);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .projected_keys(),
        vec![eth_key, hype_key, btc_key]
    );

    harness.hover(
        filtered_row0.origin.x.value() + 60.0,
        filtered_row0.origin.y.value() + filtered_row0.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        let handle_op = harness
            .window()
            .visual_style(wl.hover_drag_handle_node())
            .map_or(0.0, |v| v.opacity);
        assert!(
            handle_op > 0.99,
            "drag handle must reappear when returning to All polarity without sort"
        );
    }
}

#[test]
fn pro_telemetry_hover_card_sparkline_range_bar_and_breadth_footer() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let hype = perp_entry(&hl_route, "HYPE", "USDC", "USDC", "HYPE");
    let btc_key = btc.key.clone();
    let hype_key = hype.key.clone();
    let btc_s = btc;
    let hype_s = hype;

    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        WatchlistConfig::from_entries(vec![btc_key.clone(), hype_key]),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker_spec(
                    btc_s.key.clone(),
                    TickerSpec {
                        monotonic_id: Some(1),
                        open: "60000",
                        high: Some("66000"),
                        low: Some("58000"),
                        last: "64000",
                        volume: "1000",
                        quote_volume: Some("64000000"),
                        mark_price: Some("64010"),
                        index_price: Some("63990"),
                        ts_ms: 1_700_000_000_000,
                    },
                ),
            );
            rig.set_fetch_ok(
                hype_s.key.clone(),
                make_ticker_spec(
                    hype_s.key.clone(),
                    TickerSpec {
                        monotonic_id: Some(1),
                        open: "25.00",
                        high: None,
                        low: None,
                        last: "24.00",
                        volume: "50000",
                        quote_volume: Some("1200000"),
                        mark_price: Some("24.02"),
                        index_price: Some("23.98"),
                        ts_ms: 1_700_000_000_000,
                    },
                ),
            );
            rig.load_binance(vec![btc_s]);
            rig.load_hyperliquid(vec![hype_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.resize(980.0, 620.0);
    harness.pump_until(Duration::from_secs(3), |h| {
        let t = h.visible_texts();
        t.iter().any(|s| s.contains("64,000")) && t.iter().any(|s| s.contains("24.00"))
    });

    let rig = rig_slot.lock().clone().expect("rig");
    assert_eq!(rig.candle_request_count(), 0);
    for (i, (price, formatted)) in [
        ("64100", "64,100.00"),
        ("64250", "64,250.00"),
        ("64050", "64,050.00"),
        ("64400", "64,400.00"),
    ]
    .iter()
    .enumerate()
    {
        rig.push_ticker(
            &btc_key,
            make_ticker_spec(
                btc_key.clone(),
                TickerSpec {
                    monotonic_id: Some(2 + i as i64),
                    open: "60000",
                    high: Some("66000"),
                    low: Some("58000"),
                    last: price,
                    volume: "1050",
                    quote_volume: Some("67000000"),
                    mark_price: Some("64410"),
                    index_price: Some("64390"),
                    ts_ms: 1_700_000_000_000 + (i as i64 + 1) * 1000,
                },
            ),
        );
        harness.pump_until(Duration::from_secs(2), |h| {
            h.visible_texts().iter().any(|s| s.contains(formatted))
        });
    }
    assert_eq!(rig.candle_request_count(), 0);

    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.active_width_tier(), WidthTier::UltraWide);
        assert!(wl.sparkline_len(&btc_key) >= 4);
        let b = wl.breadth();
        assert_eq!(b.up, 1);
        assert_eq!(b.down, 1);
        assert_eq!(b.active_count, 2);
        assert_eq!(b.unique_count, 2);
        assert!(wl.flash_triggers_total() >= 4);
    }

    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    harness.hover(
        row0_rect.origin.x.value() + 80.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(3, 16.6);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .hover_card_visible()
    );
    assert_contains_text(harness.window(), "64,410.00");
    assert_contains_text(harness.window(), "64,390.00");
    assert_contains_text(harness.window(), "13.79%");
    assert_contains_text(harness.window(), "Live");
    assert_not_blank(&harness.readback());
}

#[test]
fn row_context_menu_copy_move_remove_and_stream_resilience() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let btc = spot_entry(&route, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&route, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    let btc_s = btc;
    let eth_s = eth;

    let cfg = WatchlistConfig {
        lists: vec![
            WatchlistGroupConfig {
                id: SmolStr::new_static("main"),
                name: SmolStr::new_static("Main"),
                entries: vec![btc_key.clone(), eth_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("archive"),
                name: SmolStr::new_static("Archive"),
                entries: Vec::new(),
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("main"),
    };

    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_err(btc_s.key.clone(), MarketError::ServiceClosed);
            rig.set_subscribe_prefill(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(50),
                    "60000",
                    "68000",
                    "900",
                    Some("61200000"),
                ),
            );
            rig.set_fetch_ok(
                eth_s.key.clone(),
                make_ticker(
                    eth_s.key.clone(),
                    Some(1),
                    "3000",
                    "3200",
                    "5000",
                    Some("16000000"),
                ),
            );
            rig.load_binance(vec![btc_s, eth_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let t = h.visible_texts();
        t.iter().any(|s| s.contains("68,000")) && t.iter().any(|s| s.contains("3,200"))
    });

    let rig = rig_slot.lock().clone().expect("rig");
    let fetches_before_gap = rig.fetch_count(&btc_key);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(60),
            "60000",
            "69500",
            "950",
            Some("66025000"),
        ),
    );
    rig.push_gap(&btc_key);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("69,500"))
    });
    assert!(rig.fetch_count(&btc_key) > fetches_before_gap);

    rig.push_status(&eth_key, StreamState::Reconnecting { attempt: 2 });
    harness.pump_frames(3, 16.6);
    let row1_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(1).expect("row 1"))
    };
    harness.hover(
        row1_rect.origin.x.value() + 80.0,
        row1_rect.origin.y.value() + row1_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Reconnecting #2");

    let sub_before = rig.subscribe_count(&eth_key);
    rig.close_stream(&eth_key, StreamCloseReason::ServiceClosed);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("Retry (1)"))
    });
    assert_contains_text(harness.window(), "3,200");

    rig.clear_subscribe_err(&eth_key);
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(5),
            "3000",
            "3450",
            "5200",
            Some("17940000"),
        ),
    );
    let retry_all_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .retry_all_btn_node();
    harness.click_node(retry_all_btn);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("3,450"))
    });
    assert!(rig.subscribe_count(&eth_key) > sub_before);

    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    right_click(
        &mut harness,
        row0_rect.origin.x.value() + 80.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Copy symbol");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.clipboard().last().map(|s| s.as_str()),
        Some("BTC/USDT")
    );

    right_click(
        &mut harness,
        row0_rect.origin.x.value() + 80.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Move to · Archive");
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), "BTC/USDT");

    let tab1 = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .tab_node(1)
        .expect("tab 1");
    harness.click_node(tab1);
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "BTC/USDT");

    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    right_click(
        &mut harness,
        row0_rect.origin.x.value() + 80.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Remove from all lists");
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), "BTC/USDT");
}

#[test]
fn capacity_limit_at_100_entries_virtual_scroll_and_duplicate_guard() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let all_entries: Vec<ListingInfo> = (0..=MAX_WATCHLIST_ENTRIES)
        .map(|i| {
            let sym = format!("T{i}USDT");
            spot_entry(&binance_route, &format!("T{i}"), "USDT", &sym)
        })
        .collect();
    let initial_keys: Vec<ListingKey> = all_entries[..MAX_WATCHLIST_ENTRIES]
        .iter()
        .map(|e| e.key.clone())
        .collect();
    let dup_key = initial_keys[0].clone();
    let extra_key = all_entries[MAX_WATCHLIST_ENTRIES].key.clone();

    let entries_setup = all_entries;
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        WatchlistConfig::from_entries(initial_keys),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            for (idx, entry) in entries_setup.iter().enumerate() {
                let price = format!("{}", 100 + idx);
                rig.set_fetch_ok(
                    entry.key.clone(),
                    make_ticker(
                        entry.key.clone(),
                        Some(1),
                        "100",
                        &price,
                        "50",
                        Some("5000"),
                    ),
                );
            }
            rig.load_binance(entries_setup);
            register_rig(services, &rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("T0/USDT"))
    });
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Grid,
        "Followed instruments",
    );

    harness.wheel_px(640.0, 400.0, 0.0, 600.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .scroll_row_offset()
            > 0
    );
    assert_not_contains_text(harness.window(), "T0/USDT");

    harness.wheel_px(640.0, 400.0, 0.0, -600.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .scroll_row_offset(),
        0
    );

    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(dup_key));
    harness.click_a11y(accesskit::Role::Button, "Add instrument");
    assert_contains_text(
        harness.window(),
        "The instrument is already in the watchlist",
    );

    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(extra_key));
    harness.click_a11y(accesskit::Role::Button, "Add instrument");
    assert_contains_text(
        harness.window(),
        "The watchlist already follows 100 instruments",
    );

    let dismiss = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Close")
        })
        .expect("dismiss close button");
    harness.click(
        dismiss.x + dismiss.width * 0.5,
        dismiss.y + dismiss.height * 0.5,
    );
    assert_not_contains_text(
        harness.window(),
        "The watchlist already follows 100 instruments",
    );
}

#[test]
fn workspace_switch_warm_cache_locale_timezone_reduce_motion_and_a11y_gates() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let lb_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let btc = spot_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let aapl = us_entry(&lb_route, "AAPL.US", "Apple Inc.");
    let btc_key = btc.key.clone();
    let aapl_key = aapl.key.clone();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchlistWidget>()
        .expect("register watchlist");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg = VersionedWidgetConfig::encode(&WatchlistConfig::from_entries(vec![
        btc_key.clone(),
        aapl_key.clone(),
    ]))
    .expect("encode config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("Markets"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.watchlist"),
                            config: Some(encoded_cfg),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws_b.clone(),
                name: SmolStr::new_static("Blank"),
                layout: WorkspaceLayout::single_empty_pane(),
            },
        ],
        widget_defaults: Default::default(),
    };

    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let btc_s = btc;
    let aapl_s = aapl;

    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new());
            rig.set_fetch_ok(
                btc_s.key.clone(),
                make_ticker(
                    btc_s.key.clone(),
                    Some(1),
                    "60000",
                    "65000",
                    "1200",
                    Some("78000000"),
                ),
            );
            rig.set_fetch_ok(
                aapl_s.key.clone(),
                make_ticker(
                    aapl_s.key.clone(),
                    Some(1),
                    "180.00",
                    "185.50",
                    "9500",
                    Some("1762250"),
                ),
            );
            rig.load_binance(vec![btc_s]);
            rig.load_longbridge(vec![aapl_s]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("65,000")) && texts.iter().any(|t| t.contains("185.50"))
    });

    let rig = rig_slot.lock().clone().expect("rig");
    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(2),
            "60000",
            "65500",
            "1250",
            Some("81875000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("65,500"))
    });

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws_b,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "65,500");

    rig.set_fetch_err(btc_key.clone(), MarketError::ServiceClosed);
    rig.set_fetch_err(aapl_key.clone(), MarketError::ServiceClosed);

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws_a,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);

    assert_contains_text(harness.window(), "65,500");
    assert_contains_text(harness.window(), "185.50");
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_a)
            .expect("wl")
            .sparkline_len(&btc_key)
            >= 2
    );

    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(3),
            "60000",
            "65500",
            "1250",
            Some("81875000"),
        ),
    );
    rig.set_fetch_ok(
        aapl_key.clone(),
        make_ticker(
            aapl_key,
            Some(3),
            "180.00",
            "185.50",
            "9500",
            Some("1762250"),
        ),
    );
    harness.pump_until_idle(120);

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "涨跌幅");
    assert_contains_text(harness.window(), "走势");
    harness.set_language(Locale::En);

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    harness.set_reduce_motion(true);
    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(4),
            "60000",
            "66200",
            "1300",
            Some("86060000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("66,200"))
    });
    assert!(harness.pump_until_idle(15).idle);

    harness.run_standard_ui_gates();
    harness.pump_until_idle(30);

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    let table_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_a)
            .expect("wl");
        harness.rect_of(wl.table_slot_node())
    };
    let before = harness.readback();
    assert_region_non_uniform(&before, pane_rect);

    harness.click_text("BTC/USDT");
    harness.pump_frames(2, 16.6);
    let after = harness.readback();
    assert_region_changed(&before, &after, table_rect, 0.0005);
    assert_no_row_selection(&harness, &pane_a);

    harness.hover(4.0, 4.0);
    harness.pump_until_idle(30);
    let after_leave = harness.readback();
    assert_eq!(region_diff_ratio(&before, &after_leave, table_rect, 0), 0.0);

    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Add instrument");
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::Row, "row 0").is_some());
    assert!(find_node_by_text(harness.window(), "BTC/USDT").is_some());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn hover_card_12_single_line_rows_no_overflow_and_left_anchored_range() {
    let rig = Arc::new(FakeMarketRig::new());
    let mut perp = perp_entry(&rig.binance_perp, "BTC", "USDT", "USDT", "BTCUSDT");
    perp.quantity_kind = QuantityKind::Contracts;
    let mut micro_spot = spot_entry(&rig.binance_spot, "SHIB", "USDT", "SHIBUSDT");
    micro_spot.price_tick = dec("0.00000001");
    let perp_key = perp.key.clone();
    let micro_key = micro_spot.key.clone();

    rig.load_binance(vec![perp, micro_spot]);
    rig.set_fetch_ok(
        perp_key.clone(),
        make_ticker_spec(
            perp_key.clone(),
            TickerSpec {
                monotonic_id: Some(1),
                open: "48444.0",
                high: Some("49000.0"),
                low: Some("47000.0"),
                last: "47400.0",
                volume: "9840000",
                quote_volume: Some("4650000000"),
                mark_price: Some("47405.5"),
                index_price: Some("47401.2"),
                ts_ms: 1_700_000_123_000,
            },
        ),
    );
    rig.set_fetch_ok(
        micro_key.clone(),
        make_ticker_spec(
            micro_key.clone(),
            TickerSpec {
                monotonic_id: Some(1),
                open: "0.00001200",
                high: Some("0.00001350"),
                low: Some("0.00001150"),
                last: "0.00001285",
                volume: "520000000",
                quote_volume: Some("6682000"),
                mark_price: None,
                index_price: None,
                ts_ms: 1_700_000_123_000,
            },
        ),
    );

    let cfg = WatchlistConfig::from_entries(vec![perp_key, micro_key]);
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(960.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_frames(2, 16.6);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("47,400"))
    });
    harness.pump_until_idle(80);

    let (vol0_node, not0_node) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        (
            wl.row_volume_node(0).expect("row 0 vol"),
            wl.row_notional_node(0).expect("row 0 notional"),
        )
    };
    let vol0_text = harness
        .window()
        .text_content(vol0_node)
        .expect("vol text")
        .text
        .clone();
    let not0_text = harness
        .window()
        .text_content(not0_node)
        .expect("notional text")
        .text
        .clone();
    assert_eq!(vol0_text.as_str(), "9.84M");
    assert_eq!(not0_text.as_str(), "4.65B");
    for forbidden in ["Contracts", "合约", "USDT", "BTC"] {
        assert!(!vol0_text.contains(forbidden));
        assert!(!not0_text.contains(forbidden));
    }

    for locale in [Locale::ZhCn, Locale::En] {
        harness.set_language(locale);
        for dpr in [1.0_f32, 1.25, 1.5, 2.0] {
            harness.headless.resize_window(
                harness.win,
                LogicalSize::new(px(960.0), px(520.0)),
                ScaleFactor::new(dpr),
            );
            harness.pump_frames(3, 16.6);
            let row0_rect = {
                let wl = harness
                    .manager
                    .stage()
                    .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                    .expect("wl");
                harness.rect_of(wl.row_node(0).expect("row 0"))
            };
            harness.hover(
                row0_rect.origin.x.value() + 120.0,
                row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
            );
            harness.pump_frames(3, 16.6);

            let (card_node, label_nodes, value_nodes, range_fill) = {
                let wl = harness
                    .manager
                    .stage()
                    .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                    .expect("wl");
                assert!(wl.hover_card_visible(), "locale={locale:?} dpr={dpr}");
                (
                    wl.hover_card_node().expect("hover card node"),
                    *wl.hover_card_label_nodes().expect("hover card label nodes"),
                    *wl.hover_card_value_nodes().expect("hover card value nodes"),
                    wl.hover_card_range_fill_node()
                        .expect("hover card range fill"),
                )
            };

            let card_rect = harness.rect_of(card_node);
            let card_top = card_rect.origin.y.value();
            let card_bottom = card_top + card_rect.size.height.value();
            let mut prev_y = -1.0_f32;
            for (idx, lbl_node) in label_nodes.iter().enumerate() {
                let r = harness.rect_of(*lbl_node);
                assert!(
                    r.origin.y.value() > prev_y,
                    "label {idx} not strictly below previous row at locale={locale:?} dpr={dpr}"
                );
                assert!(
                    r.origin.y.value() >= card_top + 1.0
                        && r.origin.y.value() + r.size.height.value() <= card_bottom - 1.0,
                    "label {idx} overflowed card at locale={locale:?} dpr={dpr}: row={r:?} card={card_rect:?}"
                );
                prev_y = r.origin.y.value();
            }
            for (idx, val_node) in value_nodes.iter().enumerate() {
                let r = harness.rect_of(*val_node);
                assert!(
                    r.origin.y.value() >= card_top + 1.0
                        && r.origin.y.value() + r.size.height.value() <= card_bottom - 1.0,
                    "value {idx} overflowed card at locale={locale:?} dpr={dpr}: row={r:?} card={card_rect:?}"
                );
            }

            let win = harness.window();
            let expected_labels = match locale {
                Locale::ZhCn => ("最高价", "最低价", "标记价", "指数价"),
                Locale::En => ("High", "Low", "Mark Price", "Index Price"),
            };
            assert_eq!(
                win.text_content(label_nodes[2]).unwrap().text.as_str(),
                expected_labels.0
            );
            assert_eq!(
                win.text_content(label_nodes[3]).unwrap().text.as_str(),
                expected_labels.1
            );
            assert_eq!(
                win.text_content(label_nodes[8]).unwrap().text.as_str(),
                expected_labels.2
            );
            assert_eq!(
                win.text_content(label_nodes[9]).unwrap().text.as_str(),
                expected_labels.3
            );

            assert_eq!(
                win.text_content(value_nodes[2]).unwrap().text.as_str(),
                "49,000.00"
            );
            assert_eq!(
                win.text_content(value_nodes[3]).unwrap().text.as_str(),
                "47,000.00"
            );
            assert_eq!(
                win.text_content(value_nodes[7]).unwrap().text.as_str(),
                "47,405.50"
            );
            assert_eq!(
                win.text_content(value_nodes[8]).unwrap().text.as_str(),
                "47,401.20"
            );

            let card_vol = win.text_content(value_nodes[5]).unwrap().text.as_str();
            let card_not = win.text_content(value_nodes[6]).unwrap().text.as_str();
            match locale {
                Locale::ZhCn => assert_eq!(card_vol, "9.84M 合约"),
                Locale::En => assert_eq!(card_vol, "9.84M Contracts"),
            }
            assert_eq!(card_not, "4.65B USDT");

            let fill_motion = win.node_motion(range_fill);
            let expected_fill_w = RANGE_TRACK_WIDTH_PX * 0.2;
            let expected_tx = expected_fill_w - RANGE_TRACK_WIDTH_PX;
            assert!((fill_motion.scale.x - 1.0).abs() <= 1e-4);
            assert!((fill_motion.opacity.unwrap_or(0.0) - 1.0).abs() <= 1e-4);
            assert!(
                (fill_motion.translate.x - expected_tx).abs() <= 0.5,
                "expected left-anchored fill tx={expected_tx}, got {}",
                fill_motion.translate.x
            );
        }
    }

    let row1_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(1).expect("row 1"))
    };
    harness.hover(
        row1_rect.origin.x.value() + 120.0,
        row1_rect.origin.y.value() + row1_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(3, 16.6);
    let value_nodes = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        *wl.hover_card_value_nodes().expect("hover card value nodes")
    };
    assert_eq!(
        harness
            .window()
            .text_content(value_nodes[2])
            .unwrap()
            .text
            .as_str(),
        "0.00001350"
    );
    assert_eq!(
        harness
            .window()
            .text_content(value_nodes[3])
            .unwrap()
            .text
            .as_str(),
        "0.00001150"
    );
    assert_eq!(
        harness
            .window()
            .text_content(value_nodes[7])
            .unwrap()
            .text
            .as_str(),
        "--"
    );
    assert_eq!(
        harness
            .window()
            .text_content(value_nodes[8])
            .unwrap()
            .text
            .as_str(),
        "--"
    );
    assert_not_blank(&harness.readback());
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn pane_resize_and_origin_shift_realigns_all_row_overlays_immediately() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();

    rig.load_binance(vec![btc, eth]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "48000",
            "47300",
            "1200",
            Some("56760000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "1500",
            "1475",
            "9800",
            Some("14455000"),
        ),
    );

    let spy_shared = Arc::new(FollowSpyShared::new());
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchlistWidget>()
        .expect("register watchlist");
    registry
        .register_widget::<FollowSpyWidget>()
        .expect("register spy");

    let left_pane_id = PaneId::generate();
    let watch_pane_id = PaneId::generate();
    let watch_cfg = WatchlistConfig::from_entries(vec![btc_key, eth_key.clone()]);
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(WorkspaceId::new("resize-test")),
        entries: vec![WorkspaceEntry {
            id: WorkspaceId::new("resize-test"),
            name: SmolStr::new_static("ResizeSplit"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.32).expect("split ratio"),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: left_pane_id,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(FollowSpyWidget::DESCRIPTOR.id.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&FollowSpyConfig).expect("spy cfg"),
                            ),
                        },
                        follow_group: None,
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: watch_pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(WatchlistWidget::DESCRIPTOR.id.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&watch_cfg).expect("wl cfg"),
                            ),
                        },
                        follow_group: None,
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let rig_setup = Arc::clone(&rig);
    let spy_setup = Arc::clone(&spy_shared);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(640.0)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&rig_setup) as Arc<dyn CatalogReader>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&rig_setup) as Arc<dyn MarketDataSource>);
            services.insert::<FollowSpyShared>(Arc::clone(&spy_setup));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("BTC/USDT"))
    });
    harness.pump_until_idle(80);

    let initial_slot = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&watch_pane_id)
            .expect("wl");
        assert_eq!(wl.active_width_tier(), WidthTier::UltraWide);
        harness.rect_of(wl.table_slot_node())
    };
    assert!(initial_slot.origin.x.value() > 300.0);

    harness.click(
        initial_slot.origin.x.value() + 120.0,
        initial_slot.origin.y.value() + 14.0,
    );
    harness.hover(
        initial_slot.origin.x.value() + 120.0,
        initial_slot.origin.y.value() + 14.0,
    );
    rig.push_ticker(
        &eth_key,
        make_ticker(
            eth_key.clone(),
            Some(2),
            "1500",
            "1460",
            "10500",
            Some("15330000"),
        ),
    );
    harness.pump_frames(2, 16.6);

    let assert_overlays_aligned = |h: &WidgetHarness, phase: &str| {
        let wl = h
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&watch_pane_id)
            .expect("wl");
        let slot = h.rect_of(wl.table_slot_node());
        assert_eq!(
            h.window().children(wl.backdrop_layer_node()).len(),
            3 + wl.mounted_row_slots(),
            "{phase}: unexpected backdrop overlay count"
        );
        for (name, node) in [
            ("hover_veil", wl.hover_veil_node()),
            ("hover_edge", wl.hover_edge_node()),
            ("flash_bar_0", wl.row_flash_node(0).expect("flash 0")),
            ("flash_bar_1", wl.row_flash_node(1).expect("flash 1")),
        ] {
            let r = h.rect_of(node);
            assert!(
                (r.origin.x.value() - slot.origin.x.value()).abs() <= 0.5
                    && (r.size.width.value() - slot.size.width.value()).abs() <= 0.5,
                "{phase}: {name} misaligned rect={r:?} vs slot={slot:?}"
            );
        }
        let drag_r = h.rect_of(wl.hover_drag_handle_node());
        assert!(
            (drag_r.origin.x.value() - (slot.origin.x.value() + 2.0)).abs() <= 0.5,
            "{phase}: hover_drag_handle misaligned rect={drag_r:?} vs slot={slot:?}"
        );
    };

    assert_overlays_aligned(&harness, "initial-split");

    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(1440.0), px(640.0)),
        ScaleFactor::ONE,
    );
    harness.pump_frame(16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&watch_pane_id)
            .expect("wl");
        assert_eq!(wl.active_width_tier(), WidthTier::UltraWide);
    }
    assert_overlays_aligned(&harness, "same-tier-horizontal-resize-single-frame");

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().toggle_maximize(
            &watch_pane_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    let max_slot = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&watch_pane_id)
            .expect("wl");
        harness.rect_of(wl.table_slot_node())
    };
    assert!(max_slot.origin.x.value() < 40.0);
    assert!(max_slot.size.width.value() > initial_slot.size.width.value() + 200.0);
    assert_overlays_aligned(&harness, "maximized-single-frame");

    harness.hover(
        max_slot.origin.x.value() + 80.0,
        max_slot.origin.y.value() + 14.0,
    );
    harness.pump_frames(2, 16.6);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&watch_pane_id)
            .expect("wl")
            .hover_card_visible()
    );

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().toggle_maximize(
            &watch_pane_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frames(3, 16.6);
    assert_overlays_aligned(&harness, "restored-split");
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&watch_pane_id)
            .expect("wl");
        assert!(!wl.hover_card_visible());
        let hover_op = harness
            .window()
            .node_motion(wl.hover_veil_node())
            .opacity
            .unwrap_or(0.0);
        assert!(hover_op <= 0.01);
    }
}

#[test]
fn pinned_entry_uses_pin_slash_in_hover_and_context_menu_and_no_kind_badges() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth_perp = perp_entry(&rig.binance_perp, "ETH", "USDT", "USDT", "ETHUSDT");
    let aapl = us_entry(&rig.longbridge_us, "AAPL.US", "Apple Inc.");
    let btc_key = btc.key.clone();
    let eth_key = eth_perp.key.clone();
    let aapl_key = aapl.key.clone();

    rig.load_binance(vec![btc, eth_perp]);
    rig.load_longbridge(vec![aapl]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "61000",
            "100",
            Some("6100000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "3100",
            "500",
            Some("1550000"),
        ),
    );
    rig.set_fetch_ok(
        aapl_key.clone(),
        make_ticker(
            aapl_key.clone(),
            Some(1),
            "180",
            "185",
            "900",
            Some("166500"),
        ),
    );

    let cfg = WatchlistConfig::from_entries(vec![btc_key, eth_key, aapl_key]);
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(1000.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_frames(2, 16.6);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("BTC/USDT"))
    });
    harness.pump_until_idle(80);

    for text in harness.visible_texts() {
        assert_ne!(text.as_str(), "SPOT");
        assert_ne!(text.as_str(), "PERP");
        assert_ne!(text.as_str(), "US");
        assert_ne!(text.as_str(), "OUT");
    }

    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    let row0_cx = row0_rect.origin.x.value() + 120.0;
    let row0_cy = row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5;
    harness.hover(row0_cx, row0_cy);
    harness.pump_frames(2, 16.6);

    assert!(find_node_by_a11y(harness.window(), accesskit::Role::Button, "Pin to top").is_none());
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::Button, "Remove").is_none());

    right_click(&mut harness, row0_cx, row0_cy);
    let pin_item = find_node_by_a11y(harness.window(), accesskit::Role::MenuItem, "Pin")
        .expect("pin menu item");
    let pin_item_icon = harness
        .window()
        .children(pin_item.id)
        .into_iter()
        .find_map(|c| harness.window().image_content(c).map(|img| img.resource_id))
        .expect("pin menu icon");
    assert_eq!(pin_item_icon, IconName::Pin.resource_id());
    harness.click_a11y(accesskit::Role::MenuItem, "Pin to top");
    harness.pump_frames(3, 16.6);

    right_click(&mut harness, row0_cx, row0_cy);
    let unpin_item = find_node_by_a11y(harness.window(), accesskit::Role::MenuItem, "Unpin")
        .expect("unpin menu item");
    let unpin_item_icon = harness
        .window()
        .children(unpin_item.id)
        .into_iter()
        .find_map(|c| harness.window().image_content(c).map(|img| img.resource_id))
        .expect("unpin menu icon");
    assert_eq!(unpin_item_icon, IconName::PinSlash.resource_id());
}

#[test]
fn sortable_header_hover_styling_and_instrument_pin_gutter_alignment() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();

    rig.load_binance(vec![btc, eth]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "61000",
            "100",
            Some("6100000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "2950",
            "500",
            Some("1475000"),
        ),
    );

    let mut cfg = WatchlistConfig::from_entries(vec![btc_key.clone(), eth_key]);
    cfg.lists[0].pinned.push(btc_key);
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(960.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_frames(2, 16.6);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("BTC/USDT"))
    });
    harness.pump_until_idle(80);

    for dpr in [1.0_f32, 1.25, 1.5, 2.0] {
        for width in [380.0_f32, 560.0, 740.0, 960.0] {
            harness.headless.resize_window(
                harness.win,
                LogicalSize::new(px(width), px(520.0)),
                ScaleFactor::new(dpr),
            );
            harness.pump_frames(3, 16.6);
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                .expect("wl");
            let hdr_label_rect = harness.rect_of(
                wl.header_label_node(WatchColumn::Instrument)
                    .expect("instrument label"),
            );
            let pin_rect = harness.rect_of(wl.row_pin_icon_node(0).expect("row 0 pin"));
            let venue_rect = harness.rect_of(wl.row_venue_icon_node(0).expect("row 0 venue"));
            assert!(
                (hdr_label_rect.origin.x.value() - venue_rect.origin.x.value()).abs() <= 1.0,
                "width={width} dpr={dpr}: header label x={} != venue icon x={}",
                hdr_label_rect.origin.x.value(),
                venue_rect.origin.x.value()
            );
            assert!(
                pin_rect.origin.x.value() + pin_rect.size.width.value()
                    < venue_rect.origin.x.value(),
                "width={width} dpr={dpr}: pin_rect={pin_rect:?} overlaps venue_rect={venue_rect:?}"
            );
        }
    }

    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(960.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_until_idle(60);

    let theme = harness.host.current_theme(harness.headless.reactive());
    let sortable_cols = [
        WatchColumn::Instrument,
        WatchColumn::Price,
        WatchColumn::Change,
        WatchColumn::ChangePercent,
        WatchColumn::Volume,
        WatchColumn::Notional,
    ];
    let nonsortable_cols = [WatchColumn::Sparkline, WatchColumn::RangeBar];

    for col in sortable_cols {
        let (hdr_root, hdr_lbl) = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                .expect("wl");
            (
                wl.header_col_node(col),
                wl.header_label_node(col).expect("sortable header label"),
            )
        };
        let st = harness
            .window()
            .state_style(hdr_root)
            .expect("sortable header state style");
        assert_eq!(st.rest.fill, Some(Color::TRANSPARENT));
        assert_eq!(
            st.hover.as_ref().and_then(|h| h.fill),
            Some(theme.palette.hover_veil)
        );
        assert_eq!(
            harness
                .window()
                .text_content(hdr_lbl)
                .unwrap()
                .style_override
                .as_ref()
                .unwrap()
                .color,
            theme.palette.text_muted
        );

        let r = harness.rect_of(hdr_root);
        let nodes_before = harness.dom_nodes().len();
        let before_img = harness.readback();
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(r.origin.x.value() + r.size.width.value() * 0.5),
                    px(r.origin.y.value() + r.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(!out.did_layout, "header hover triggered layout on {col:?}");
        assert_eq!(harness.dom_nodes().len(), nodes_before);
        harness.pump_frames(6, 16.6);
        assert_eq!(
            harness
                .window()
                .text_content(hdr_lbl)
                .unwrap()
                .style_override
                .as_ref()
                .unwrap()
                .color,
            theme.palette.text_primary
        );
        let after_img = harness.readback();
        assert_region_changed(&before_img, &after_img, r, 0.0005);
    }

    for col in nonsortable_cols {
        let (hdr_root, hdr_lbl) = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                .expect("wl");
            (
                wl.header_col_node(col),
                wl.header_label_node(col).expect("nonsortable label"),
            )
        };
        assert!(harness.window().state_style(hdr_root).is_none());
        let r = harness.rect_of(hdr_root);
        harness.hover(
            r.origin.x.value() + r.size.width.value() * 0.5,
            r.origin.y.value() + r.size.height.value() * 0.5,
        );
        harness.pump_until_idle(20);
        assert_eq!(
            harness
                .window()
                .text_content(hdr_lbl)
                .unwrap()
                .style_override
                .as_ref()
                .unwrap()
                .color,
            theme.palette.text_muted
        );
    }

    let (price_hdr, price_lbl, vol_lbl) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        (
            wl.header_col_node(WatchColumn::Price),
            wl.header_label_node(WatchColumn::Price)
                .expect("price label"),
            wl.header_label_node(WatchColumn::Volume)
                .expect("volume label"),
        )
    };
    harness.click_node(price_hdr);
    harness.pump_frames(2, 16.6);
    harness.hover(4.0, 4.0);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .window()
            .text_content(price_lbl)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color,
        theme.palette.text_primary
    );
    assert_eq!(
        harness
            .window()
            .text_content(vol_lbl)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color,
        theme.palette.text_muted
    );
}

#[test]
fn table_cursor_defaults_to_arrow_and_drag_handle_uses_grab() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    rig.load_binance(vec![btc, eth]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "61000",
            "100",
            Some("6100000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "2950",
            "500",
            Some("1475000"),
        ),
    );

    let cfg = WatchlistConfig::from_entries(vec![btc_key, eth_key]);
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(960.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("BTC/USDT"))
    });
    harness.pump_until_idle(60);

    let (slot_rect, row0_rect) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        (
            harness.rect_of(wl.table_slot_node()),
            harness.rect_of(wl.row_node(0).expect("row 0")),
        )
    };

    for col in WatchColumn::ALL {
        let cell_rect = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                .expect("wl");
            harness.rect_of(wl.row_cell_node(0, col).expect("row 0 cell"))
        };
        let out = harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(cell_rect.origin.x.value() + cell_rect.size.width.value() * 0.5),
                    px(cell_rect.origin.y.value() + cell_rect.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        assert_eq!(
            out.cursor,
            Cursor::Default,
            "data cell cursor on {col:?} should be Default"
        );
    }

    let empty_y = slot_rect.origin.y.value() + slot_rect.size.height.value() - 24.0;
    assert!(empty_y > row0_rect.origin.y.value() + row0_rect.size.height.value() * 2.5);
    let empty_out = harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5),
                px(empty_y),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(empty_out.cursor, Cursor::Default);

    let row0_mid_y = row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5;
    harness.hover(row0_rect.origin.x.value() + 80.0, row0_mid_y);
    harness.pump_frames(2, 16.6);
    let drag_pt = LogicalPoint::new(px(row0_rect.origin.x.value() + 8.0), px(row0_mid_y));
    let grab_out = harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: drag_pt,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(grab_out.cursor, Cursor::Grab);
    let down_out = harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: drag_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(down_out.cursor, Cursor::Grabbing);
    let up_out = harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(row0_rect.origin.x.value() + 80.0), px(row0_mid_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(up_out.cursor, Cursor::Default);
    harness.pump_frames(2, 16.6);

    for col in WatchColumn::ALL {
        let hdr_rect = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                .expect("wl");
            harness.rect_of(wl.header_col_node(col))
        };
        let out = harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(hdr_rect.origin.x.value() + hdr_rect.size.width.value() * 0.5),
                    px(hdr_rect.origin.y.value() + hdr_rect.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let expected = if col.sort_column().is_some() {
            Cursor::Pointer
        } else {
            Cursor::Default
        };
        assert_eq!(out.cursor, expected, "header cursor mismatch for {col:?}");
    }
}

#[test]
fn row_context_menu_preserves_row_hover_until_dismissed() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    rig.load_binance(vec![btc, eth]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "61000",
            "100",
            Some("6100000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "3060",
            "500",
            Some("1530000"),
        ),
    );

    let mut cfg = WatchlistConfig::from_entries(vec![btc_key.clone(), eth_key.clone()]);
    cfg.lists[0].sort = Some(WatchlistSort::new(
        WatchlistSortColumn::ChangePercent,
        SortDirection::Desc,
    ));
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(960.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        let t = h.visible_texts();
        t.iter().any(|s| s.contains("61,000")) && t.iter().any(|s| s.contains("3,060"))
    });
    harness.pump_frames(40, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.projected_keys(), vec![eth_key.clone(), btc_key.clone()]);
    }

    let (slot_rect, row1_rect, hover_veil, hover_edge, drag_handle) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        (
            harness.rect_of(wl.table_slot_node()),
            harness.rect_of(wl.row_node(1).expect("row 1")),
            wl.hover_veil_node(),
            wl.hover_edge_node(),
            wl.hover_drag_handle_node(),
        )
    };
    let expected_local_y = row1_rect.origin.y.value() - slot_rect.origin.y.value();
    let row1_cx = row1_rect.origin.x.value() + 140.0;
    let row1_cy = row1_rect.origin.y.value() + row1_rect.size.height.value() * 0.5;

    let idle_img = harness.readback();
    harness.hover(row1_cx, row1_cy);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert!(wl.hover_card_visible());
    }
    assert!(
        harness
            .window()
            .node_motion(hover_veil)
            .opacity
            .unwrap_or(0.0)
            >= 0.99
    );

    right_click(&mut harness, row1_cx, row1_cy);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert!(wl.active_popup_root().is_some());
        assert!(!wl.hover_card_visible());
    }
    assert!(
        harness
            .window()
            .node_motion(hover_veil)
            .opacity
            .unwrap_or(0.0)
            >= 0.99
    );
    assert!(
        harness
            .window()
            .node_motion(hover_edge)
            .opacity
            .unwrap_or(0.0)
            >= 0.99
    );
    assert!((harness.window().node_motion(hover_veil).translate.y - expected_local_y).abs() <= 0.5);
    assert!(
        harness
            .window()
            .visual_style(drag_handle)
            .map_or(0.0, |v| v.opacity)
            <= 0.01
    );

    let copy_item = find_node_by_a11y(harness.window(), accesskit::Role::MenuItem, "Copy symbol")
        .expect("copy menu item");
    let copy_rect = harness.rect_of(copy_item.id);
    harness.hover(
        copy_rect.origin.x.value() + copy_rect.size.width.value() * 0.5,
        copy_rect.origin.y.value() + copy_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(3, 16.6);

    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(2),
            "60000",
            "69000",
            "150",
            Some("10350000"),
        ),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|s| s.contains("69,000"))
    });
    harness.pump_frames(40, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.projected_keys(), vec![eth_key.clone(), btc_key.clone()]);
    }

    assert!(
        harness
            .window()
            .node_motion(hover_veil)
            .opacity
            .unwrap_or(0.0)
            >= 0.99
    );
    assert!(
        harness
            .window()
            .node_motion(hover_edge)
            .opacity
            .unwrap_or(0.0)
            >= 0.99
    );
    assert!((harness.window().node_motion(hover_veil).translate.y - expected_local_y).abs() <= 0.5);
    let menu_open_img = harness.readback();
    let unoccluded_strip = ui::math::LogicalRect::new(
        px(row1_rect.origin.x.value() + 20.0),
        row1_rect.origin.y,
        px(90.0),
        row1_rect.size.height,
    );
    assert_region_changed(&idle_img, &menu_open_img, unoccluded_strip, 0.0005);

    harness.click_a11y(accesskit::Role::MenuItem, "Copy symbol");
    harness.pump_frames(4, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert!(wl.active_popup_root().is_none());
        assert_eq!(wl.projected_keys(), vec![btc_key, eth_key]);
    }
    assert!(
        harness
            .window()
            .node_motion(hover_veil)
            .opacity
            .unwrap_or(0.0)
            <= 0.01
    );

    harness.hover(row1_cx, row1_cy);
    harness.pump_frames(2, 16.6);
    right_click(&mut harness, row1_cx, row1_cy);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert!(wl.active_popup_root().is_none());
        assert!(wl.hover_card_visible());
    }
    assert!(
        harness
            .window()
            .node_motion(hover_veil)
            .opacity
            .unwrap_or(0.0)
            >= 0.99
    );
}

#[test]
fn standalone_pin_column_insets_plain_change_percent_and_centered_headers() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    rig.load_binance(vec![btc, eth]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "62400",
            "1200",
            Some("74880000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "2880",
            "5400",
            Some("15552000"),
        ),
    );

    let mut cfg = WatchlistConfig::from_entries(vec![btc_key.clone(), eth_key.clone()]);
    cfg.lists[0].pinned.push(btc_key.clone());
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("BTC/USDT"))
    });
    harness.pump_until_idle(60);

    let theme = harness.host.current_theme(harness.headless.reactive());

    for dpr in [1.0_f32, 1.25, 1.5, 2.0] {
        for (width, expected_tier) in [
            (360.0_f32, WidthTier::Narrow),
            (520.0_f32, WidthTier::Medium),
            (740.0_f32, WidthTier::Wide),
            (960.0_f32, WidthTier::UltraWide),
        ] {
            harness.headless.resize_window(
                harness.win,
                LogicalSize::new(px(width), px(520.0)),
                ScaleFactor::new(dpr),
            );
            harness.pump_frames(3, 16.6);
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                .expect("wl");
            assert_eq!(wl.active_width_tier(), expected_tier);

            assert!(wl.header_label_node(WatchColumn::Pin).is_none());
            assert!(wl.header_sort_icon_node(WatchColumn::Pin).is_none());
            assert!(
                harness
                    .window()
                    .resolve_tooltip(wl.header_col_node(WatchColumn::Pin))
                    .is_none()
            );

            let pin_hdr_rect = harness.rect_of(wl.header_col_node(WatchColumn::Pin));
            let pin_cell_rect =
                harness.rect_of(wl.row_cell_node(0, WatchColumn::Pin).expect("pin cell"));
            let pin_icon_node = wl.row_pin_icon_node(0).expect("pin icon");
            let pin_icon_rect = harness.rect_of(pin_icon_node);
            assert!(
                (pin_hdr_rect.size.width.value() - 14.0).abs() <= 0.5,
                "pin col width={:?} width={width} dpr={dpr}",
                pin_hdr_rect.size.width
            );
            assert!(
                harness
                    .window()
                    .children(wl.row_cell_node(0, WatchColumn::Pin).expect("pin cell"))
                    .contains(&pin_icon_node)
            );
            assert!(
                !harness
                    .window()
                    .children(
                        wl.row_cell_node(0, WatchColumn::Instrument)
                            .expect("inst cell")
                    )
                    .contains(&pin_icon_node)
            );
            assert!(
                pin_icon_rect.origin.x.value() >= pin_cell_rect.origin.x.value() - 0.5
                    && pin_icon_rect.origin.x.value() + pin_icon_rect.size.width.value()
                        <= pin_cell_rect.origin.x.value() + pin_cell_rect.size.width.value() + 0.5
            );

            let inst_hdr_rect = harness.rect_of(wl.header_col_node(WatchColumn::Instrument));
            let inst_lbl_rect = harness.rect_of(
                wl.header_label_node(WatchColumn::Instrument)
                    .expect("inst label"),
            );
            let inst_cell_rect =
                harness.rect_of(wl.row_cell_node(0, WatchColumn::Instrument).expect("inst"));
            let venue_rect = harness.rect_of(wl.row_venue_icon_node(0).expect("venue"));
            assert!(
                ((inst_lbl_rect.origin.x.value() - inst_hdr_rect.origin.x.value()) - 2.0).abs()
                    <= 0.75,
                "instrument header left inset mismatch at width={width} dpr={dpr}"
            );
            assert!(
                ((venue_rect.origin.x.value() - inst_cell_rect.origin.x.value()) - 2.0).abs()
                    <= 0.75,
                "instrument cell left inset mismatch at width={width} dpr={dpr}"
            );

            let right_cols = [
                (WatchColumn::Price, wl.row_price_node(0).expect("price")),
                (WatchColumn::Change, wl.row_change_node(0).expect("change")),
                (WatchColumn::ChangePercent, wl.row_pct_node(0).expect("pct")),
                (WatchColumn::Volume, wl.row_volume_node(0).expect("vol")),
                (WatchColumn::Notional, wl.row_notional_node(0).expect("not")),
            ];
            for (col, val_node) in right_cols {
                if !expected_tier.shows_column(col) {
                    continue;
                }
                let hdr_rect = harness.rect_of(wl.header_col_node(col));
                let lbl_rect = harness.rect_of(wl.header_label_node(col).expect("right hdr label"));
                let cell_rect = harness.rect_of(wl.row_cell_node(0, col).expect("right cell"));
                let val_rect = harness.rect_of(val_node);
                let hdr_right_gap = (hdr_rect.origin.x.value() + hdr_rect.size.width.value())
                    - (lbl_rect.origin.x.value() + lbl_rect.size.width.value());
                let cell_right_gap = (cell_rect.origin.x.value() + cell_rect.size.width.value())
                    - (val_rect.origin.x.value() + val_rect.size.width.value());
                assert!(
                    (hdr_right_gap - 2.0).abs() <= 0.75,
                    "{col:?} header right inset={hdr_right_gap} at width={width} dpr={dpr}"
                );
                assert!(
                    (cell_right_gap - 2.0).abs() <= 0.75,
                    "{col:?} cell right inset={cell_right_gap} at width={width} dpr={dpr}"
                );
            }

            if expected_tier == WidthTier::UltraWide {
                for col in [WatchColumn::Sparkline, WatchColumn::RangeBar] {
                    assert!(wl.header_sort_icon_node(col).is_none());
                    let hdr_rect = harness.rect_of(wl.header_col_node(col));
                    let lbl_rect = harness.rect_of(wl.header_label_node(col).expect("center lbl"));
                    let hdr_cx = hdr_rect.origin.x.value() + hdr_rect.size.width.value() * 0.5;
                    let lbl_cx = lbl_rect.origin.x.value() + lbl_rect.size.width.value() * 0.5;
                    assert!(
                        (hdr_cx - lbl_cx).abs() <= 1.0,
                        "{col:?} header not centered: hdr_cx={hdr_cx} lbl_cx={lbl_cx} dpr={dpr}"
                    );
                }
            }
        }
    }

    let (pct_cell_0, pct_node_0, pct_node_1, pin_cell_1_rect) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        (
            wl.row_cell_node(0, WatchColumn::ChangePercent)
                .expect("pct cell 0"),
            wl.row_pct_node(0).expect("pct 0"),
            wl.row_pct_node(1).expect("pct 1"),
            harness.rect_of(wl.row_cell_node(1, WatchColumn::Pin).expect("pin cell 1")),
        )
    };
    assert_eq!(harness.window().children(pct_cell_0), vec![pct_node_0]);
    let pct0_style = harness
        .window()
        .text_content(pct_node_0)
        .expect("pct0 text")
        .style_override
        .as_ref()
        .expect("pct0 style");
    assert_eq!(pct0_style.align, TextAlign::End);
    assert!(pct0_style.tabular_nums);
    assert_eq!(pct0_style.color, theme.palette.market_up);
    let pct1_style = harness
        .window()
        .text_content(pct_node_1)
        .expect("pct1 text")
        .style_override
        .as_ref()
        .expect("pct1 style");
    assert_eq!(pct1_style.color, theme.palette.market_down);

    harness.click(
        pin_cell_1_rect.origin.x.value() + pin_cell_1_rect.size.width.value() * 0.5,
        pin_cell_1_rect.origin.y.value() + pin_cell_1_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.projected_keys(), vec![btc_key, eth_key]);
    }
    assert_no_row_selection(&harness, &harness.primary_pane);
    harness.click_a11y(accesskit::Role::Button, "Add instrument");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .spy
            .picker_requests()
            .last()
            .expect("picker request")
            .current,
        None
    );
}

#[test]
fn header_tooltips_full_names_live_sort_status_and_locale_abbreviations() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let aapl = us_entry(&rig.longbridge_us, "AAPL.US", "Apple Inc.");
    let btc_key = btc.key.clone();
    let aapl_key = aapl.key.clone();
    rig.load_binance(vec![btc]);
    rig.load_longbridge(vec![aapl]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker_spec(
            btc_key.clone(),
            TickerSpec {
                monotonic_id: Some(1),
                open: "60000",
                high: Some("62000"),
                low: Some("59000"),
                last: "61000",
                volume: "500",
                quote_volume: Some("30500000"),
                mark_price: None,
                index_price: None,
                ts_ms: 1_700_000_000_000,
            },
        ),
    );
    rig.set_fetch_ok(
        aapl_key.clone(),
        make_ticker_spec(
            aapl_key.clone(),
            TickerSpec {
                monotonic_id: Some(1),
                open: "180",
                high: Some("188"),
                low: Some("179"),
                last: "185",
                volume: "12000",
                quote_volume: Some("2220000"),
                mark_price: None,
                index_price: None,
                ts_ms: 1_700_000_000_000,
            },
        ),
    );

    let cfg = WatchlistConfig {
        lists: vec![
            WatchlistGroupConfig {
                id: SmolStr::new_static("crypto"),
                name: SmolStr::new_static("Crypto"),
                entries: vec![btc_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("us"),
                name: SmolStr::new_static("US"),
                entries: vec![aapl_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("mixed"),
                name: SmolStr::new_static("Mixed"),
                entries: vec![btc_key, aapl_key],
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("crypto"),
    };
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(820.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("BTC/USDT"))
    });
    harness.pump_until_idle(60);

    let assert_header_text = |h: &WidgetHarness, col: WatchColumn, expected: &str| {
        let wl = h
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&h.primary_pane)
            .expect("wl");
        let lbl = wl.header_label_node(col).expect("header label");
        assert_eq!(
            h.window().text_content(lbl).unwrap().text.as_str(),
            expected
        );
    };
    let assert_no_header_truncation = |h: &WidgetHarness, label: &str| {
        let wl = h
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&h.primary_pane)
            .expect("wl");
        for col in WatchColumn::ALL {
            let Some(lbl) = wl.header_label_node(col) else {
                continue;
            };
            if !wl.active_width_tier().shows_column(col) {
                continue;
            }
            let col_r = h.rect_of(wl.header_col_node(col));
            let lbl_r = h.rect_of(lbl);
            let reserved = if col.sort_column().is_some() {
                10.0 + 2.0 + 2.0
            } else {
                0.0
            };
            assert!(
                lbl_r.size.width.value() + reserved <= col_r.size.width.value() + 0.5,
                "{label}: header {col:?} truncated lbl_w={} reserved={reserved} col_w={}",
                lbl_r.size.width.value(),
                col_r.size.width.value()
            );
        }
    };

    for locale in [Locale::En, Locale::ZhCn] {
        harness.set_language(locale);
        harness.pump_frames(3, 16.6);

        let (tab0, tab1, tab2) = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                .expect("wl");
            (
                wl.tab_node(0).expect("t0"),
                wl.tab_node(1).expect("t1"),
                wl.tab_node(2).expect("t2"),
            )
        };

        harness.click_node(tab0);
        harness.pump_until_idle(20);
        match locale {
            Locale::En => {
                assert_header_text(&harness, WatchColumn::Change, "24h Chg");
                assert_header_text(&harness, WatchColumn::ChangePercent, "24h %");
                assert_header_text(&harness, WatchColumn::RangeBar, "Range");
                assert_header_text(&harness, WatchColumn::Volume, "24h Vol");
                assert_header_text(&harness, WatchColumn::Notional, "24h Val");
            }
            Locale::ZhCn => {
                assert_header_text(&harness, WatchColumn::Change, "24h 涨跌额");
                assert_header_text(&harness, WatchColumn::ChangePercent, "24h 涨跌幅");
                assert_header_text(&harness, WatchColumn::RangeBar, "区间");
                assert_header_text(&harness, WatchColumn::Volume, "24h 成交量");
                assert_header_text(&harness, WatchColumn::Notional, "24h 成交额");
            }
        }
        assert_no_header_truncation(&harness, "ultrawide-820-24h");

        let (pin_hdr, range_hdr, spark_hdr, price_hdr, notional_hdr, row0_rect) = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                .expect("wl");
            (
                wl.header_col_node(WatchColumn::Pin),
                wl.header_col_node(WatchColumn::RangeBar),
                wl.header_col_node(WatchColumn::Sparkline),
                wl.header_col_node(WatchColumn::Price),
                wl.header_col_node(WatchColumn::Notional),
                harness.rect_of(wl.row_node(0).expect("row 0")),
            )
        };
        assert!(harness.window().resolve_tooltip(pin_hdr).is_none());
        let range_tip = harness
            .window()
            .resolve_tooltip(range_hdr)
            .expect("range tip");
        let spark_tip = harness
            .window()
            .resolve_tooltip(spark_hdr)
            .expect("spark tip");
        match locale {
            Locale::En => {
                assert_eq!(range_tip.text.as_str(), "Range");
                assert_eq!(spark_tip.text.as_str(), "Trend");
            }
            Locale::ZhCn => {
                assert_eq!(range_tip.text.as_str(), "区间");
                assert_eq!(spark_tip.text.as_str(), "走势");
            }
        }

        let notional_tip_default = harness
            .window()
            .resolve_tooltip(notional_hdr)
            .expect("notional tip");
        for sp in &notional_tip_default.spans {
            assert!(notional_tip_default.text.is_char_boundary(sp.start));
            assert!(notional_tip_default.text.is_char_boundary(sp.end));
            assert!(sp.start <= sp.end);
        }
        match locale {
            Locale::En => {
                assert_eq!(
                    notional_tip_default.text.as_str(),
                    "24h Traded Notional\nClick to sort · Current: Default"
                );
            }
            Locale::ZhCn => {
                assert_eq!(
                    notional_tip_default.text.as_str(),
                    "24h 成交额\n点击可排序 · 当前：默认排序"
                );
            }
        }

        harness.click_node(price_hdr);
        harness.pump_until_idle(20);
        let price_tip_desc = harness
            .window()
            .resolve_tooltip(price_hdr)
            .expect("price tip desc");
        let notional_tip_other = harness
            .window()
            .resolve_tooltip(notional_hdr)
            .expect("notional tip other");
        match locale {
            Locale::En => {
                assert_eq!(
                    price_tip_desc.text.as_str(),
                    "Price\nClick to sort · Current: Desc"
                );
                assert_eq!(
                    notional_tip_other.text.as_str(),
                    "24h Traded Notional\nClick to sort · Current: Price Desc"
                );
            }
            Locale::ZhCn => {
                assert_eq!(
                    price_tip_desc.text.as_str(),
                    "价格\n点击可排序 · 当前：降序"
                );
                assert_eq!(
                    notional_tip_other.text.as_str(),
                    "24h 成交额\n点击可排序 · 当前：价格 降序"
                );
            }
        }

        harness.click_node(price_hdr);
        harness.pump_until_idle(20);
        let price_tip_asc = harness
            .window()
            .resolve_tooltip(price_hdr)
            .expect("price tip asc");
        match locale {
            Locale::En => assert!(price_tip_asc.text.ends_with("Current: Asc")),
            Locale::ZhCn => assert!(price_tip_asc.text.ends_with("当前：升序")),
        }

        harness.click_node(price_hdr);
        harness.pump_until_idle(20);
        let price_tip_reset = harness
            .window()
            .resolve_tooltip(price_hdr)
            .expect("price tip reset");
        match locale {
            Locale::En => assert!(price_tip_reset.text.ends_with("Current: Default")),
            Locale::ZhCn => assert!(price_tip_reset.text.ends_with("当前：默认排序")),
        }

        harness.hover(
            row0_rect.origin.x.value() + 100.0,
            row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
        );
        harness.pump_frames(3, 16.6);
        let card_range_lbl = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                .expect("wl");
            wl.hover_card_label_nodes().expect("hover card label nodes")[5]
        };
        let card_range_text = harness
            .window()
            .text_content(card_range_lbl)
            .unwrap()
            .text
            .as_str();
        match locale {
            Locale::En => assert_eq!(card_range_text, "Range"),
            Locale::ZhCn => assert_eq!(card_range_text, "区间"),
        }

        harness.click_node(tab1);
        harness.pump_until_idle(20);
        match locale {
            Locale::En => {
                assert_header_text(&harness, WatchColumn::Change, "1D Chg");
                assert_header_text(&harness, WatchColumn::ChangePercent, "1D %");
                assert_header_text(&harness, WatchColumn::Volume, "1D Vol");
                assert_header_text(&harness, WatchColumn::Notional, "1D Val");
            }
            Locale::ZhCn => {
                assert_header_text(&harness, WatchColumn::Change, "当日涨跌额");
                assert_header_text(&harness, WatchColumn::ChangePercent, "当日涨跌幅");
                assert_header_text(&harness, WatchColumn::Volume, "当日成交量");
                assert_header_text(&harness, WatchColumn::Notional, "当日成交额");
            }
        }
        assert_no_header_truncation(&harness, "ultrawide-820-us");

        harness.click_node(tab2);
        harness.pump_until_idle(20);
        match locale {
            Locale::En => {
                assert_header_text(&harness, WatchColumn::Change, "Chg");
                assert_header_text(&harness, WatchColumn::ChangePercent, "Chg%");
                assert_header_text(&harness, WatchColumn::Volume, "Vol");
                assert_header_text(&harness, WatchColumn::Notional, "Val");
            }
            Locale::ZhCn => {
                assert_header_text(&harness, WatchColumn::Change, "涨跌额");
                assert_header_text(&harness, WatchColumn::ChangePercent, "涨跌幅");
                assert_header_text(&harness, WatchColumn::Volume, "成交量");
                assert_header_text(&harness, WatchColumn::Notional, "成交额");
            }
        }
        assert_no_header_truncation(&harness, "ultrawide-820-mixed");
    }

    let notional_hdr = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        wl.header_col_node(WatchColumn::Notional)
    };
    let nr = harness.rect_of(notional_hdr);
    harness.hover(
        nr.origin.x.value() + nr.size.width.value() * 0.5,
        nr.origin.y.value() + nr.size.height.value() * 0.5,
    );
    harness.pump_frames(35, 16.6);
    let (active_anchor, _) = harness
        .window()
        .active_tooltip()
        .expect("header tooltip should appear after dwell delay");
    assert_eq!(active_anchor, notional_hdr);
    let tip_lbl = harness
        .window()
        .active_tooltip_label()
        .expect("tooltip label");
    let tip_txt = harness
        .window()
        .text_content(tip_lbl)
        .unwrap()
        .text
        .as_str();
    assert!(tip_txt.contains('\n'));
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn toolbar_right_aligned_polarity_only_across_densities_locales_and_widths() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let hype = perp_entry(&rig.hyperliquid_perp, "HYPE", "USDC", "USDC", "HYPE");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    let hype_key = hype.key.clone();

    rig.load_binance(vec![btc, eth]);
    rig.load_hyperliquid(vec![hype]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "100",
            "110",
            "1000",
            Some("110000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(eth_key.clone(), Some(1), "100", "92", "1000", Some("92000")),
    );
    rig.set_fetch_ok(
        hype_key.clone(),
        make_ticker(
            hype_key.clone(),
            Some(1),
            "100",
            "105",
            "1000",
            Some("105000"),
        ),
    );

    let cfg = WatchlistConfig {
        lists: vec![
            WatchlistGroupConfig {
                id: SmolStr::new_static("mixed"),
                name: SmolStr::new_static("Mixed"),
                entries: vec![btc_key.clone(), eth_key.clone(), hype_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("all_up"),
                name: SmolStr::new_static("AllUp"),
                entries: vec![btc_key.clone(), hype_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("mixed"),
    };
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("HYPE/USDC:USDC"))
    });
    harness.pump_until_idle(60);

    let pane_id = harness.primary_pane.clone();
    let baseline_nodes = harness.dom_nodes().len();

    for dpr in [1.0_f32, 1.5, 2.0] {
        for width in [320.0_f32, 360.0, 640.0, 960.0] {
            harness.headless.resize_window(
                harness.win,
                LogicalSize::new(px(width), px(520.0)),
                ScaleFactor::new(dpr),
            );
            for locale in [Locale::En, Locale::ZhCn] {
                harness.set_language(locale);
                harness.pump_frames(3, 16.6);
                assert_toolbar_layout_aligned(&harness, &pane_id, locale);
                assert_no_visible_text_overlap(harness.window());
            }
        }
    }

    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(640.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.set_language(Locale::En);
    harness.pump_frames(3, 16.6);
    assert_eq!(
        harness.dom_nodes().len(),
        baseline_nodes,
        "cycling widths and locales must not leak toolbar nodes"
    );

    let (up_btn, down_btn, all_btn) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        assert_eq!(wl.polarity(), FilterPolarity::All);
        assert!(wl.row_venue_icon_node(0).is_some());
        (
            wl.polarity_btn_node(FilterPolarity::UpOnly),
            wl.polarity_btn_node(FilterPolarity::DownOnly),
            wl.polarity_btn_node(FilterPolarity::All),
        )
    };
    harness.click_node(up_btn);
    harness.pump_until_idle(40);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        assert_eq!(wl.polarity(), FilterPolarity::UpOnly);
        assert_eq!(wl.projected_keys(), vec![btc_key.clone(), hype_key.clone()]);
        assert_eq!(wl.breadth().up, 2);
        assert_eq!(wl.breadth().down, 1);
    }
    let theme = harness.host.current_theme(harness.headless.reactive());
    let seg_root = harness.window().parent(up_btn).expect("seg root");
    let capsule = harness.window().first_child(seg_root).expect("capsule");
    assert_eq!(
        harness
            .window()
            .visual_style(capsule)
            .expect("capsule visual")
            .background,
        theme.palette.control_hover
    );
    let up_r = harness.window().node_screen_rect(up_btn);
    assert_eq!(
        harness.window().node_motion(capsule).rect_override(),
        Some([
            up_r.origin.x.0,
            up_r.origin.y.0,
            up_r.size.width.0,
            up_r.size.height.0,
        ])
    );
    assert!(
        harness
            .window()
            .visual_style(up_btn)
            .expect("up seg visual")
            .background
            .is_transparent()
    );
    for node in harness.dom_nodes() {
        if node.id == up_btn {
            assert_eq!(node.a11y_toggled, Some(accesskit::Toggled::True));
        } else if node.id == all_btn || node.id == down_btn {
            assert_eq!(node.a11y_toggled, Some(accesskit::Toggled::False));
        }
    }

    let tab1 = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&pane_id)
        .expect("wl")
        .tab_node(1)
        .expect("tab 1");
    harness.click_node(tab1);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        assert_eq!(wl.polarity(), FilterPolarity::UpOnly);
        assert_eq!(wl.projected_keys(), vec![btc_key.clone(), hype_key.clone()]);
    }

    harness.click_node(down_btn);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        assert_eq!(wl.polarity(), FilterPolarity::DownOnly);
        assert!(wl.projected_keys().is_empty());
        assert_eq!(wl.breadth().up, 2);
        assert_eq!(wl.breadth().down, 0);
    }
    assert_contains_text(harness.window(), "No matching instruments");

    harness.set_language(Locale::ZhCn);
    harness.pump_frames(3, 16.6);
    assert_toolbar_layout_aligned(&harness, &pane_id, Locale::ZhCn);
    assert_contains_text(harness.window(), "未找到匹配的标的");
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        assert_eq!(wl.polarity(), FilterPolarity::DownOnly);
        let zh_down_btn = wl.polarity_btn_node(FilterPolarity::DownOnly);
        let zh_theme = harness.host.current_theme(harness.headless.reactive());
        let zh_seg = harness.window().parent(zh_down_btn).expect("zh seg root");
        let zh_capsule = harness.window().first_child(zh_seg).expect("zh capsule");
        assert_eq!(
            harness
                .window()
                .visual_style(zh_capsule)
                .expect("zh capsule visual")
                .background,
            zh_theme.palette.control_hover
        );
        let zh_down_r = harness.window().node_screen_rect(zh_down_btn);
        assert_eq!(
            harness.window().node_motion(zh_capsule).rect_override(),
            Some([
                zh_down_r.origin.x.0,
                zh_down_r.origin.y.0,
                zh_down_r.size.width.0,
                zh_down_r.size.height.0,
            ])
        );
        assert!(
            harness
                .window()
                .visual_style(zh_down_btn)
                .expect("zh down seg visual")
                .background
                .is_transparent()
        );
    }

    let new_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&pane_id)
        .expect("wl")
        .new_list_btn_node();
    harness.click_node(new_btn);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        assert_eq!(wl.list_count(), 3);
        assert_eq!(wl.polarity(), FilterPolarity::DownOnly);
    }

    let tab2 = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&pane_id)
        .expect("wl")
        .tab_node(2)
        .expect("tab 2");
    let tab2_rect = harness.rect_of(tab2);
    right_click(
        &mut harness,
        tab2_rect.origin.x.value() + tab2_rect.size.width.value() * 0.5,
        tab2_rect.origin.y.value() + tab2_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "删除列表");
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        assert_eq!(wl.list_count(), 2);
        assert_eq!(wl.polarity(), FilterPolarity::DownOnly);
    }

    let tab0 = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&pane_id)
        .expect("wl")
        .tab_node(0)
        .expect("tab 0");
    harness.click_node(tab0);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        assert_eq!(wl.polarity(), FilterPolarity::DownOnly);
        assert_eq!(wl.projected_keys(), vec![eth_key.clone()]);
    }

    let saved = decode_saved_watchlist_config(&harness);
    let saved_val = serde_json::to_value(&saved).expect("serialize saved config");
    let saved_obj = saved_val.as_object().expect("config object");
    assert_eq!(saved_obj.len(), 2);
    assert!(saved_obj.contains_key("lists"));
    assert!(saved_obj.contains_key("active_list_id"));
    let saved_json = saved_val.to_string();
    assert!(!saved_json.contains("polarity"));
    assert!(!saved_json.contains("venue_filter"));
    assert!(!saved_json.contains("search"));

    let zh_all_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&pane_id)
        .expect("wl")
        .polarity_btn_node(FilterPolarity::All);
    harness.click_node(zh_all_btn);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        assert_eq!(wl.polarity(), FilterPolarity::All);
        assert_eq!(wl.projected_keys(), vec![btc_key, eth_key, hype_key]);
    }

    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    harness.hover(
        row0_rect.origin.x.value() + 80.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_id)
            .expect("wl")
            .hover_card_visible()
    );
    assert_contains_text(harness.window(), "Spot");
}

#[test]
fn row_click_publishes_follow_without_selection_state_or_redraw() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let unloaded = ListingKey::new(rig.longbridge_us.clone(), "AAPL/USD");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    rig.load_binance(vec![btc, eth]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "61000",
            "100",
            Some("6100000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "3060",
            "500",
            Some("1530000"),
        ),
    );

    let cfg = WatchlistConfig::from_entries(vec![btc_key.clone(), eth_key, unloaded]);
    let rig_setup = Arc::clone(&rig);
    let mut standalone = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg.clone(),
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    standalone.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("61,000"))
    });
    standalone.pump_until_idle(60);

    let (table_rect, row0_rect, row1_rect) = {
        let wl = standalone
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&standalone.primary_pane)
            .expect("wl");
        (
            standalone.rect_of(wl.table_slot_node()),
            standalone.rect_of(wl.row_node(0).expect("row 0")),
            standalone.rect_of(wl.row_node(1).expect("row 1")),
        )
    };
    let idle_img = standalone.readback();

    let pt0 = LogicalPoint::new(
        px(row0_rect.origin.x.value() + 120.0),
        px(row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5),
    );
    standalone.hover(pt0.x.value(), pt0.y.value());
    standalone.pump_until_idle(30);

    let nodes_before = standalone.dom_nodes().len();
    let rebuilds_before = standalone.headless.batch_rebuilds(standalone.win);
    for _ in 0..5 {
        standalone.headless.inject_input(
            standalone.win,
            InputKind::PointerDown {
                position: pt0,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        standalone.headless.inject_input(
            standalone.win,
            InputKind::PointerUp {
                position: pt0,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        let out = standalone.pump_frame(16.6);
        assert!(!out.did_layout, "clicking hovered row must not relayout");
        assert!(!out.did_paint, "clicking hovered row must not repaint");
        assert!(out.idle, "standalone hovered row click must stay idle");
    }
    assert_eq!(standalone.dom_nodes().len(), nodes_before);
    assert_eq!(
        standalone.headless.batch_rebuilds(standalone.win),
        rebuilds_before
    );
    assert_no_row_selection(&standalone, &standalone.primary_pane);

    standalone.click(
        row1_rect.origin.x.value() + 120.0,
        row1_rect.origin.y.value() + row1_rect.size.height.value() * 0.5,
    );
    standalone.pump_frames(2, 16.6);
    assert_no_row_selection(&standalone, &standalone.primary_pane);

    standalone.hover(4.0, 4.0);
    standalone.pump_until_idle(30);
    let after_img = standalone.readback();
    assert_eq!(region_diff_ratio(&idle_img, &after_img, table_rect, 0), 0.0);

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchlistWidget>()
        .expect("register watchlist");
    registry
        .register_widget::<FollowSpyWidget>()
        .expect("register spy");
    let watch_pane_id = PaneId::generate();
    let spy_pane_id = PaneId::generate();
    let group_1 = FollowGroup::new(1).expect("group 1");
    let ws_id = WorkspaceId::generate();
    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("FollowUnloaded"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.75).expect("ratio"),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: watch_pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.watchlist"),
                            config: Some(VersionedWidgetConfig::encode(&cfg).expect("encode")),
                        },
                        follow_group: Some(group_1),
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: spy_pane_id,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.test_follow_spy"),
                            config: Some(
                                VersionedWidgetConfig::encode(&FollowSpyConfig).expect("encode"),
                            ),
                        },
                        follow_group: Some(group_1),
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };
    let spy_shared = Arc::new(FollowSpyShared::new());
    let spy_setup = Arc::clone(&spy_shared);
    let rig_setup2 = Arc::clone(&rig);
    let mut linked = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        document,
        LogicalSize::new(px(1200.0), px(640.0)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            register_rig(services, &rig_setup2);
            services.insert(spy_setup);
        },
    );
    linked.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("61,000"))
    });
    let (r0, r2) = {
        let wl = linked
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&watch_pane_id)
            .expect("wl");
        (
            linked.rect_of(wl.row_node(0).expect("row 0")),
            linked.rect_of(wl.row_node(2).expect("row 2")),
        )
    };
    linked.click(
        r0.origin.x.value() + 100.0,
        r0.origin.y.value() + r0.size.height.value() * 0.5,
    );
    linked.pump_frames(2, 16.6);
    assert_eq!(spy_shared.received_count.load(Ordering::Acquire), 1);
    assert_eq!(
        spy_shared.received.lock().last(),
        Some(&InstrumentSelection::new(btc_key))
    );

    linked.click(
        r2.origin.x.value() + 100.0,
        r2.origin.y.value() + r2.size.height.value() * 0.5,
    );
    linked.pump_frames(2, 16.6);
    assert_eq!(
        spy_shared.received_count.load(Ordering::Acquire),
        1,
        "clicking an unloaded route row must not publish follow"
    );
    assert_no_row_selection(&linked, &watch_pane_id);
}

#[test]
fn hover_drag_handle_uses_text_primary_color_across_theme_and_locale() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    rig.load_binance(vec![btc, eth]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "61000",
            "100",
            Some("6100000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "2950",
            "500",
            Some("1475000"),
        ),
    );

    let cfg = WatchlistConfig::from_entries(vec![btc_key, eth_key]);
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(960.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("BTC/USDT"))
    });
    harness.pump_until_idle(60);

    let assert_icon_is_text_primary = |h: &WidgetHarness, phase: &str| {
        let theme = h.host.current_theme(h.headless.reactive());
        let icon_node = h
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&h.primary_pane)
            .expect("wl")
            .hover_drag_icon_node();
        let img = h
            .window()
            .image_content(icon_node)
            .expect("hover drag icon image");
        assert_eq!(
            img.resource_id,
            IconName::DotsSixVertical.resource_id(),
            "{phase}: wrong icon resource"
        );
        assert_eq!(
            img.tint, theme.palette.text_primary,
            "{phase}: drag handle icon must use text_primary"
        );
        assert_ne!(
            img.tint, theme.palette.text_muted,
            "{phase}: drag handle icon must not use text_muted"
        );
    };

    assert_icon_is_text_primary(&harness, "initial");

    let (drag_handle, row0_rect) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        (
            wl.hover_drag_handle_node(),
            harness.rect_of(wl.row_node(0).expect("row 0")),
        )
    };
    let gutter_rect = ui::math::LogicalRect::new(
        row0_rect.origin.x,
        row0_rect.origin.y,
        px(16.0),
        row0_rect.size.height,
    );
    let idle_img = harness.readback();
    assert!(
        harness
            .window()
            .visual_style(drag_handle)
            .map_or(0.0, |v| v.opacity)
            <= 0.01
    );

    harness.hover(
        row0_rect.origin.x.value() + 120.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert!(
        harness
            .window()
            .visual_style(drag_handle)
            .map_or(0.0, |v| v.opacity)
            >= 0.99
    );
    let hovered_img = harness.readback();
    assert_region_changed(&idle_img, &hovered_img, gutter_rect, 0.01);

    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.pump_frames(2, 16.6);
    assert_icon_is_text_primary(&harness, "asia-scheme");

    harness.set_language(Locale::ZhCn);
    harness.pump_frames(2, 16.6);
    assert_icon_is_text_primary(&harness, "zh-locale");

    harness.set_language(Locale::En);
    harness.set_market_scheme(MarketColorScheme::International);
    harness.pump_frames(2, 16.6);
    assert_icon_is_text_primary(&harness, "restored-theme");

    let price_hdr = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .header_col_node(WatchColumn::Price);
    harness.click_node(price_hdr);
    harness.pump_frames(2, 16.6);
    harness.hover(
        row0_rect.origin.x.value() + 120.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert!(
        harness
            .window()
            .visual_style(drag_handle)
            .map_or(0.0, |v| v.opacity)
            <= 0.01,
        "drag handle must stay hidden when sorted"
    );
}

#[test]
fn header_tab_in_popover_rename_double_click_guard_and_cancel_commit_paths() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let btc_key = btc.key.clone();
    rig.load_binance(vec![btc]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "61000",
            "100",
            Some("6100000"),
        ),
    );

    let cfg = WatchlistConfig {
        lists: vec![
            WatchlistGroupConfig {
                id: SmolStr::new_static("main"),
                name: SmolStr::new_static("Core"),
                entries: vec![btc_key.clone()],
                pinned: Vec::new(),
                sort: None,
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("alt"),
                name: SmolStr::new_static("Alt"),
                entries: vec![btc_key],
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("main"),
    };
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("61,000"))
    });
    harness.pump_until_idle(60);

    let baseline_nodes = harness.window().live_node_count();
    let saves_before = harness.spy.saved_documents().len();

    let tab0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert!(!wl.is_renaming());
        assert!(wl.rename_cancel_btn_node().is_none());
        assert!(wl.rename_confirm_btn_node().is_none());
        harness.rect_of(wl.tab_node(0).expect("tab 0"))
    };
    harness.double_click(
        tab0_rect.origin.x.value() + tab0_rect.size.width.value() * 0.5,
        tab0_rect.origin.y.value() + tab0_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert!(
            !wl.is_renaming(),
            "double-clicking a watchlist header tab must never trigger rename"
        );
        assert!(wl.active_popup_root().is_none());
    }

    right_click(
        &mut harness,
        tab0_rect.origin.x.value() + tab0_rect.size.width.value() * 0.5,
        tab0_rect.origin.y.value() + tab0_rect.size.height.value() * 0.5,
    );
    let popup_before = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .active_popup_root()
        .expect("context menu popup open");
    {
        let w = harness.window();
        let rename_row = w
            .children(popup_before)
            .iter()
            .copied()
            .find(|&n| w.a11y_label(n) == Some("Rename list"))
            .expect("rename list menu row");
        let has_pencil = w.children(rename_row).iter().any(|&ch| {
            w.image_content(ch)
                .is_some_and(|img| img.resource_id == IconName::PencilSimpleLine.resource_id())
        });
        assert!(
            has_pencil,
            "watchlist tab context menu rename row must use PencilSimpleLine icon"
        );
    }
    harness.click_a11y(accesskit::Role::MenuItem, "Rename list");
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert!(wl.is_renaming());
        let rename_pop = wl.active_popup_root().expect("rename popup root");
        assert_ne!(
            rename_pop, popup_before,
            "rename UI must switch from ContextMenu to Popover"
        );
        assert!(wl.rename_text_node().is_some());
        assert!(wl.rename_cancel_btn_node().is_some());
        assert!(wl.rename_confirm_btn_node().is_some());
    }

    harness.key_tap(KeyCode::KeyA, primary_command_modifier());
    harness.type_text("DraftName");
    harness.pump_frames(2, 16.6);

    for dpr in [1.0_f32, 1.25, 1.5, 2.0] {
        harness.headless.resize_window(
            harness.win,
            LogicalSize::new(px(420.0), px(520.0)),
            ScaleFactor::new(dpr),
        );
        harness.pump_until_idle(20);
        let (pop, text_node, cancel_btn, confirm_btn) = {
            let wl = harness
                .manager
                .stage()
                .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
                .expect("wl");
            assert!(wl.is_renaming());
            (
                wl.active_popup_root().expect("popup"),
                wl.rename_text_node().expect("rename text"),
                wl.rename_cancel_btn_node().expect("rename cancel btn"),
                wl.rename_confirm_btn_node().expect("rename confirm btn"),
            )
        };
        assert_eq!(
            harness.window().editor_text(text_node).as_deref(),
            Some("DraftName")
        );
        assert_contained_within(harness.window(), text_node, pop, 1.0);
        assert_contained_within(harness.window(), cancel_btn, pop, 1.0);
        assert_contained_within(harness.window(), confirm_btn, pop, 1.0);
        assert_no_visible_text_overlap(harness.window());
    }

    harness.set_language(Locale::ZhCn);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        let cancel_btn = wl.rename_cancel_btn_node().expect("zh cancel btn");
        assert_eq!(harness.window().a11y_label(cancel_btn), Some("取消"));
        assert_eq!(
            harness
                .window()
                .editor_text(wl.rename_text_node().expect("zh text"))
                .as_deref(),
            Some("DraftName")
        );
    }

    harness.set_language(Locale::En);
    harness.pump_frames(2, 16.6);
    let cancel_btn = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        let btn = wl.rename_cancel_btn_node().expect("en cancel btn");
        assert_eq!(harness.window().a11y_label(btn), Some("Cancel"));
        btn
    };

    harness.click_node(cancel_btn);
    harness.pump_until_idle(30);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert!(!wl.is_renaming());
        assert!(wl.active_popup_root().is_none());
        assert!(wl.rename_cancel_btn_node().is_none());
        assert!(wl.rename_confirm_btn_node().is_none());
        assert!(wl.rename_text_node().is_none());
    }
    assert_contains_text(harness.window(), "Core");
    assert_not_contains_text(harness.window(), "DraftName");
    assert_eq!(harness.spy.saved_documents().len(), saves_before);
    assert_eq!(harness.window().live_node_count(), baseline_nodes);

    let tab0_rect_2 = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.tab_node(0).expect("tab 0"))
    };
    right_click(
        &mut harness,
        tab0_rect_2.origin.x.value() + tab0_rect_2.size.width.value() * 0.5,
        tab0_rect_2.origin.y.value() + tab0_rect_2.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Rename list");
    harness.pump_frames(2, 16.6);
    harness.key_tap(KeyCode::KeyA, primary_command_modifier());
    harness.type_text("EscDraft");
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(30);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert!(!wl.is_renaming());
        assert!(wl.active_popup_root().is_none());
    }
    assert_contains_text(harness.window(), "Core");
    assert_eq!(harness.window().live_node_count(), baseline_nodes);

    right_click(
        &mut harness,
        tab0_rect_2.origin.x.value() + tab0_rect_2.size.width.value() * 0.5,
        tab0_rect_2.origin.y.value() + tab0_rect_2.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Rename list");
    harness.pump_frames(2, 16.6);
    harness.click(380.0, 480.0);
    harness.pump_until_idle(30);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert!(!wl.is_renaming());
        assert!(wl.active_popup_root().is_none());
    }
    assert_eq!(harness.window().live_node_count(), baseline_nodes);

    right_click(
        &mut harness,
        tab0_rect_2.origin.x.value() + tab0_rect_2.size.width.value() * 0.5,
        tab0_rect_2.origin.y.value() + tab0_rect_2.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Rename list");
    harness.pump_frames(2, 16.6);
    harness.key_tap(KeyCode::KeyA, primary_command_modifier());
    harness.type_text("Confirmed");
    let confirm_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .rename_confirm_btn_node()
        .expect("confirm btn");
    harness.click_node(confirm_btn);
    harness.pump_until_idle(30);
    assert_contains_text(harness.window(), "Confirmed");
    assert_eq!(harness.window().live_node_count(), baseline_nodes);
}

#[test]
fn header_tabs_location_close_button_reorder_split_merge_and_capacity_guards() {
    let rig = Arc::new(FakeMarketRig::new());
    let mut infos = Vec::new();
    let mut keys = Vec::new();
    for i in 0..101 {
        let sym = format_smolstr!("TK{i}USDT");
        let base = format_smolstr!("TK{i}");
        let info = spot_entry(&rig.binance_spot, &base, "USDT", &sym);
        rig.set_fetch_ok(
            info.key.clone(),
            make_ticker(
                info.key.clone(),
                Some(1),
                "100",
                "105",
                "1000",
                Some("105000"),
            ),
        );
        keys.push(info.key.clone());
        infos.push(info);
    }
    rig.load_binance(infos);

    let is_descendant =
        |w: &ui::app::Window, mut node: ui::tree::NodeId, ancestor: ui::tree::NodeId| {
            while let Some(p) = w.parent(node) {
                if p == ancestor {
                    return true;
                }
                node = p;
            }
            false
        };

    let single_cfg = WatchlistConfig {
        lists: vec![WatchlistGroupConfig {
            id: SmolStr::new_static("solo"),
            name: SmolStr::new_static("Solo"),
            entries: vec![keys[0].clone(), keys[1].clone()],
            pinned: vec![keys[0].clone()],
            sort: Some(WatchlistSort::new(
                WatchlistSortColumn::ChangePercent,
                SortDirection::Desc,
            )),
        }],
        active_list_id: SmolStr::new_static("solo"),
    };
    let rig_a = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        single_cfg,
        move |_, services, _| {
            register_rig(services, &rig_a);
        },
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("TK0/USDT"))
    });
    harness.pump_until_idle(30);

    let pane_a = harness.primary_pane.clone();
    let chrome_a = harness
        .manager
        .stage()
        .pane_chrome_nodes(&pane_a)
        .expect("chrome");
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_a)
            .expect("wl");
        let tab0 = wl.tab_node(0).expect("tab 0");
        assert!(
            is_descendant(harness.window(), tab0, chrome_a.header_slot),
            "Watchlist tabs must live inside chrome.header_slot"
        );
        assert!(
            wl.tab_close_btn_node(0).is_none(),
            "single Watchlist tab must not expose a close button"
        );
    }

    let new_btn = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&pane_a)
        .expect("wl")
        .new_list_btn_node();
    harness.click_node(new_btn);
    harness.pump_frames(2, 16.6);
    harness.click_node(new_btn);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_a)
            .expect("wl");
        assert_eq!(wl.list_count(), 3);
        assert!(wl.tab_close_btn_node(0).is_some());
        assert!(wl.tab_close_btn_node(1).is_some());
        assert!(wl.tab_close_btn_node(2).is_some());
    }

    let close2 = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&pane_a)
        .expect("wl")
        .tab_close_btn_node(2)
        .expect("close 2");
    harness.click_node(close2);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_a)
            .expect("wl")
            .list_count(),
        2
    );

    let ids_before_reorder = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&pane_a)
        .expect("wl")
        .list_ids();
    let (r0, r1) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_a)
            .expect("wl");
        (
            harness.rect_of(wl.tab_node(0).expect("t0")),
            harness.rect_of(wl.tab_node(1).expect("t1")),
        )
    };
    let drag_start = LogicalPoint::new(px(r0.origin.x.value() + 10.0), r0.center().y);
    let drag_end = LogicalPoint::new(
        px(r1.origin.x.value() + r1.size.width.value() - 2.0),
        r0.center().y,
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: drag_start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: drag_end,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: drag_end,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(3, 16.6);
    let ids_after_reorder = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&pane_a)
        .expect("wl")
        .list_ids();
    assert_eq!(
        ids_after_reorder,
        vec![ids_before_reorder[1].clone(), ids_before_reorder[0].clone()]
    );

    let pane_b = {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness
            .manager
            .detach_and_split(
                &pane_a,
                "solo",
                &pane_a,
                widget::pane::tree::DockZone::Right,
                &mut StageEnv::new(window, reactive, &harness.registry, &harness.host),
            )
            .expect("split watchlist pane")
    };
    harness.pump_until_idle(45);
    assert_eq!(harness.manager.stage().pane_count(), 2);
    {
        let wl_b = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_b)
            .expect("wl b");
        let cfg_b = wl_b.config();
        assert_eq!(cfg_b.lists.len(), 1);
        assert_eq!(cfg_b.lists[0].name, "Solo");
        assert_eq!(
            cfg_b.lists[0].entries,
            vec![keys[0].clone(), keys[1].clone()]
        );
        assert_eq!(cfg_b.lists[0].pinned, vec![keys[0].clone()]);
        assert_eq!(
            cfg_b.lists[0].sort,
            Some(WatchlistSort::new(
                WatchlistSortColumn::ChangePercent,
                SortDirection::Desc,
            ))
        );
    }

    let split_id = harness.manager.stage().tree().split_ids()[0];
    let ratio_before = harness.manager.stage().tree().ratio(split_id);
    let pane_a_center = harness
        .rect_of(harness.manager.stage().pane_container(&pane_a).expect("a"))
        .center();
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.detach_and_merge(
            &pane_b,
            "solo",
            &pane_a,
            pane_a_center,
            &mut StageEnv::new(window, reactive, &harness.registry, &harness.host),
        ));
    }
    harness.pump_until_idle(30);
    assert_eq!(harness.manager.stage().pane_count(), 2);
    assert_eq!(harness.manager.stage().tree().ratio(split_id), ratio_before);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_b)
            .is_none(),
        "single-list Watchlist source pane must turn Empty after merge"
    );
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_a)
            .expect("wl a")
            .list_count(),
        2
    );

    let full_lists_cfg = WatchlistConfig {
        lists: (0..MAX_WATCHLISTS)
            .map(|i| WatchlistGroupConfig {
                id: format_smolstr!("full-{i}"),
                name: format_smolstr!("F{i}"),
                entries: vec![keys[0].clone()],
                pinned: Vec::new(),
                sort: None,
            })
            .collect(),
        active_list_id: SmolStr::new_static("full-0"),
    };
    let single_src_cfg = WatchlistConfig {
        lists: vec![WatchlistGroupConfig {
            id: SmolStr::new_static("extra-list"),
            name: SmolStr::new_static("Extra"),
            entries: vec![keys[100].clone()],
            pinned: Vec::new(),
            sort: None,
        }],
        active_list_id: SmolStr::new_static("extra-list"),
    };
    let mut temp_warm = WorkspaceWarmCache::default();
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.stage_mut().set_pane_content(
            &pane_a,
            PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("kytrix.watchlist"),
                config: Some(VersionedWidgetConfig::encode(&full_lists_cfg).expect("enc")),
            },
            &mut StageEnv::new(window, reactive, &harness.registry, &harness.host),
            &mut temp_warm,
        ));
        assert!(harness.manager.stage_mut().set_pane_content(
            &pane_b,
            PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("kytrix.watchlist"),
                config: Some(VersionedWidgetConfig::encode(&single_src_cfg).expect("enc")),
            },
            &mut StageEnv::new(window, reactive, &harness.registry, &harness.host),
            &mut temp_warm,
        ));
        assert!(
            !harness.manager.detach_and_merge(
                &pane_b,
                "extra-list",
                &pane_a,
                pane_a_center,
                &mut StageEnv::new(window, reactive, &harness.registry, &harness.host),
            ),
            "merge must be rejected when target already has MAX_WATCHLISTS"
        );
    }
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_b)
            .expect("wl b intact")
            .list_count(),
        1
    );

    let cap_100_cfg = WatchlistConfig {
        lists: vec![WatchlistGroupConfig {
            id: SmolStr::new_static("cap100"),
            name: SmolStr::new_static("Cap100"),
            entries: keys[..MAX_WATCHLIST_ENTRIES].to_vec(),
            pinned: Vec::new(),
            sort: None,
        }],
        active_list_id: SmolStr::new_static("cap100"),
    };
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.stage_mut().set_pane_content(
            &pane_a,
            PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("kytrix.watchlist"),
                config: Some(VersionedWidgetConfig::encode(&cap_100_cfg).expect("enc")),
            },
            &mut StageEnv::new(window, reactive, &harness.registry, &harness.host),
            &mut temp_warm,
        ));
        assert!(
            !harness.manager.detach_and_merge(
                &pane_b,
                "extra-list",
                &pane_a,
                pane_a_center,
                &mut StageEnv::new(window, reactive, &harness.registry, &harness.host),
            ),
            "merge must be rejected when combined unique entries exceed MAX_WATCHLIST_ENTRIES"
        );
    }
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&pane_b)
            .expect("wl b intact after 100 cap rejection")
            .list_count(),
        1
    );
}

#[test]
fn no_custom_keyboard_shortcuts_anywhere_in_watchlist() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    rig.load_binance(vec![btc, eth]);
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "61000",
            "100",
            Some("6100000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "2950",
            "500",
            Some("1475000"),
        ),
    );

    let cfg = WatchlistConfig::from_entries(vec![btc_key.clone(), eth_key.clone()]);
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(960.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("BTC/USDT"))
    });
    harness.pump_until_idle(60);

    let (table_slot, row0_rect) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        (
            wl.table_slot_node(),
            harness.rect_of(wl.row_node(0).expect("row 0")),
        )
    };
    assert_no_legacy_filter_controls(&harness);

    harness.click(
        row0_rect.origin.x.value() + 100.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert_ne!(harness.window().focused_node(), Some(table_slot));
    assert!(harness.window().focused_node().is_none());

    for (code, mods) in [
        (KeyCode::KeyF, primary_command_modifier()),
        (KeyCode::Slash, Modifiers::empty()),
        (KeyCode::ArrowDown, Modifiers::empty()),
        (KeyCode::ArrowUp, Modifiers::empty()),
        (KeyCode::Delete, Modifiers::empty()),
        (KeyCode::Backspace, Modifiers::empty()),
        (KeyCode::Escape, Modifiers::empty()),
    ] {
        harness.key_tap(code, mods);
        harness.pump_until_idle(20);
    }
    assert!(harness.window().focused_node().is_none());
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.polarity(), FilterPolarity::All);
        assert_eq!(wl.projected_keys(), vec![btc_key, eth_key]);
    }

    right_click(
        &mut harness,
        row0_rect.origin.x.value() + 100.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .active_popup_root()
            .is_some()
    );
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(2, 16.6);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .active_popup_root()
            .is_none(),
        "UI framework popup Escape dismissal must remain functional"
    );
}

#[test]
fn normalized_symbol_preload_postload_sort_hover_and_copy_consistency() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc_perp = perp_entry(&rig.binance_perp, "BTC", "USDT", "USDT", "BTCUSDT");
    let aapl = us_entry(&rig.longbridge_us, "AAPL.US", "Apple Inc.");
    let btc_key = btc_perp.key.clone();
    let aapl_key = aapl.key.clone();

    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "62000",
            "1000",
            Some("62000000"),
        ),
    );
    rig.set_fetch_ok(
        aapl_key.clone(),
        make_ticker(
            aapl_key.clone(),
            Some(1),
            "180",
            "186",
            "500",
            Some("93000"),
        ),
    );

    rig.load_binance(vec![btc_perp]);
    let cfg = WatchlistConfig::from_entries(vec![btc_key.clone(), aapl_key.clone()]);
    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, services, _| {
            register_rig(services, &rig_setup);
        },
    );
    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(960.0), px(520.0)),
        ScaleFactor::ONE,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("62,000"))
    });

    assert_contains_text(harness.window(), "BTC/USDT:USDT");
    assert_contains_text(harness.window(), "AAPL/USD");
    assert_not_contains_text(harness.window(), "BTCUSDT");
    assert_not_contains_text(harness.window(), "AAPL.US");

    rig.load_longbridge(vec![aapl]);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        let t = h.visible_texts();
        t.iter().any(|s| s.contains("62,000")) && t.iter().any(|s| s.contains("186"))
    });
    harness.pump_until_idle(40);

    assert_contains_text(harness.window(), "BTC/USDT:USDT");
    assert_contains_text(harness.window(), "AAPL/USD");
    assert_not_contains_text(harness.window(), "BTCUSDT");
    assert_not_contains_text(harness.window(), "AAPL.US");

    let sym_hdr = harness
        .manager
        .stage()
        .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
        .expect("wl")
        .header_col_node(WatchColumn::Instrument);
    harness.click_node(sym_hdr);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.projected_keys(), vec![aapl_key.clone(), btc_key.clone()]);
    }
    harness.click_node(sym_hdr);
    harness.pump_frames(2, 16.6);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.projected_keys(), vec![btc_key, aapl_key]);
    }

    let row0_rect = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        harness.rect_of(wl.row_node(0).expect("row 0"))
    };
    harness.hover(
        row0_rect.origin.x.value() + 120.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(3, 16.6);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl")
            .hover_card_visible()
    );
    assert_contains_text(harness.window(), "BTC/USDT:USDT");
    assert_not_contains_text(harness.window(), "BTCUSDT");

    right_click(
        &mut harness,
        row0_rect.origin.x.value() + 80.0,
        row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Copy symbol");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.clipboard().last().map(|s| s.as_str()),
        Some("BTC/USDT:USDT")
    );
}

#[test]
fn floating_scrollbar_drag_and_filter_sort_clamp() {
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let entries: Vec<ListingInfo> = (0..40)
        .map(|i| {
            let sym = format!("T{i}USDT");
            spot_entry(&binance_route, &format!("T{i}"), "USDT", &sym)
        })
        .collect();
    let keys: Vec<ListingKey> = entries.iter().map(|e| e.key.clone()).collect();
    let rig = Arc::new(FakeMarketRig::new());
    rig.load_binance(entries.clone());
    for (idx, entry) in entries.iter().enumerate() {
        let last = if idx < 2 { "90" } else { "110" };
        rig.set_fetch_ok(
            entry.key.clone(),
            make_ticker(entry.key.clone(), Some(1), "100", last, "50", Some("5000")),
        );
    }

    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        WatchlistConfig::from_entries(keys),
        move |_rt, services, _host| {
            register_rig(services, &rig_setup);
        },
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("T0/USDT"))
    });
    harness.pump_until_idle(60);

    let (sb, losers_btn, all_btn) = {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        (
            wl.table_scrollbar().clone(),
            wl.polarity_btn_node(FilterPolarity::DownOnly),
            wl.polarity_btn_node(FilterPolarity::All),
        )
    };
    assert!(sb.is_visible());

    drag_wl_scrollbar(&mut harness, &sb, 600.0);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert!(wl.scroll_row_offset() > 0);
        assert!(wl.scroll_offset_px() > 0.0);
    }
    assert_contains_text(harness.window(), "T39/USDT");

    harness.click_node(losers_btn);
    harness.pump_until_idle(60);
    {
        let wl = harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&harness.primary_pane)
            .expect("wl");
        assert_eq!(wl.scroll_row_offset(), 0);
        assert_eq!(wl.scroll_offset_px(), 0.0);
    }
    assert!(!sb.is_visible());

    harness.click_node(all_btn);
    harness.pump_until_idle(60);
    assert!(sb.is_visible());
}

#[test]
fn venue_lifecycle_empty_notice_referenced_venues_and_action_routing() {
    let rig = Arc::new(FakeMarketRig::new());
    let rig_empty = Arc::clone(&rig);
    let mut empty_harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        WatchlistConfig::default(),
        move |_rt, services, _host| {
            register_rig(services, &rig_empty);
        },
    );
    assert_eq!(
        empty_harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&empty_harness.primary_pane)
            .expect("wl")
            .referenced_venues(),
        VenueMask::EMPTY
    );
    assert_contains_text(empty_harness.window(), "Add instrument");
    empty_harness.click_a11y(accesskit::Role::Button, "Add instrument");
    empty_harness.pump_frames(2, 16.6);
    assert_eq!(empty_harness.spy.picker_requests().len(), 1);

    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let aapl = us_entry(&rig.longbridge_us, "AAPL.US", "Apple Inc.");
    let btc_key = btc.key.clone();
    let aapl_key = aapl.key;

    let cfg = WatchlistConfig {
        lists: vec![WatchlistGroupConfig {
            id: SmolStr::new_static("multi"),
            name: SmolStr::new_static("Multi"),
            entries: vec![btc_key.clone(), aapl_key.clone()],
            pinned: Vec::new(),
            sort: None,
        }],
        active_list_id: SmolStr::new_static("multi"),
    };
    let rig_multi = Arc::clone(&rig);
    let mut multi_harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_rt, services, _host| {
            register_rig(services, &rig_multi);
        },
    );

    let expected_mask = VenueMask::from_slice(&[VenueId::Binance, VenueId::Longbridge]);
    assert_eq!(
        multi_harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&multi_harness.primary_pane)
            .expect("wl")
            .referenced_venues(),
        expected_mask
    );
    assert_contains_text(multi_harness.window(), "No Market Connected");
    assert_contains_text(multi_harness.window(), "Connect Binance");
    assert_contains_text(multi_harness.window(), "Connect Longbridge");

    multi_harness.click_a11y(accesskit::Role::Button, "Connect Longbridge");
    multi_harness.pump_frames(2, 16.6);
    assert_eq!(
        multi_harness.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Longbridge)]
    );

    multi_harness.trigger_surface_action(
        &multi_harness.primary_pane.clone(),
        ACTION_OPEN_CONNECTION_CENTER,
    );
    assert_eq!(
        multi_harness.spy.venue_requests(),
        vec![
            VenueHostRequest::Connect(VenueId::Longbridge),
            VenueHostRequest::OpenConnectionCenter,
        ]
    );

    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(btc_key, Some(1), "60000", "65000", "1000", Some("65000000")),
    );
    rig.load_binance(vec![btc]);
    multi_harness.bump_catalog();
    multi_harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("65,000"))
    });

    rig.hub.set_catalog(Vec::new(), Vec::new());
    multi_harness.bump_catalog();
    multi_harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Connect Binance"))
    });
    assert_eq!(
        multi_harness
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&multi_harness.primary_pane)
            .expect("wl")
            .config()
            .lists[0]
            .entries
            .len(),
        2
    );

    let lb_cfg = WatchlistConfig {
        lists: vec![WatchlistGroupConfig {
            id: SmolStr::new_static("lb"),
            name: SmolStr::new_static("US"),
            entries: vec![aapl_key],
            pinned: Vec::new(),
            sort: None,
        }],
        active_list_id: SmolStr::new_static("lb"),
    };
    let rig_lb = Arc::new(FakeMarketRig::new());
    let mut lb_harness = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        lb_cfg,
        move |_rt, services, _host| {
            register_rig(services, &rig_lb);
        },
    );
    lb_harness.set_venue_needs_credentials(VenueId::Longbridge, false);
    assert_contains_text(lb_harness.window(), "Connect Longbridge");
    lb_harness.set_venue_state(VenueId::Longbridge, VenueLoadState::Loading);
    assert_contains_text(lb_harness.window(), "Connecting Longbridge");
    lb_harness.set_venue_state(VenueId::Longbridge, VenueLoadState::Unloaded);
    lb_harness.set_venue_needs_credentials(VenueId::Longbridge, true);
    assert_contains_text(lb_harness.window(), "Configure Credentials");
    lb_harness.click_a11y(accesskit::Role::Button, "Configure Credentials");
    lb_harness.pump_frames(2, 16.6);
    assert_eq!(
        lb_harness.spy.venue_requests(),
        vec![VenueHostRequest::ConfigureCredentials(VenueId::Longbridge)]
    );
}

#[test]
fn multi_venue_notice_routes_all_buttons_and_inmemory_rapid_cycle_preserves_lists() {
    let rig = Arc::new(FakeMarketRig::new());
    let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth = perp_entry(&rig.hyperliquid_perp, "ETH", "USDC", "USDC", "ETH");
    let aapl = us_entry(&rig.longbridge_us, "AAPL.US", "Apple Inc.");
    let btc_key = btc.key.clone();
    let eth_key = eth.key.clone();
    let aapl_key = aapl.key.clone();

    rig.hub.set_venue_load_fixture(
        VenueId::Binance,
        vec![ScopeDescriptor {
            route: rig.binance_spot.clone(),
            capabilities: crate::common::TICKER_CAPS,
            has_catalog: true,
        }],
        vec![btc],
    );
    rig.hub.set_venue_load_fixture(
        VenueId::Hyperliquid,
        vec![ScopeDescriptor {
            route: rig.hyperliquid_perp.clone(),
            capabilities: crate::common::TICKER_CAPS,
            has_catalog: true,
        }],
        vec![eth],
    );
    rig.hub.set_venue_load_fixture(
        VenueId::Longbridge,
        vec![ScopeDescriptor {
            route: rig.longbridge_us.clone(),
            capabilities: crate::common::TICKER_CAPS,
            has_catalog: true,
        }],
        vec![aapl],
    );
    rig.set_fetch_ok(
        btc_key.clone(),
        make_ticker(
            btc_key.clone(),
            Some(1),
            "60000",
            "65000",
            "1000",
            Some("65000000"),
        ),
    );
    rig.set_fetch_ok(
        eth_key.clone(),
        make_ticker(
            eth_key.clone(),
            Some(1),
            "3000",
            "3200",
            "500",
            Some("1600000"),
        ),
    );
    rig.set_fetch_ok(
        aapl_key.clone(),
        make_ticker(
            aapl_key.clone(),
            Some(1),
            "200",
            "210",
            "100",
            Some("21000"),
        ),
    );

    let cfg = WatchlistConfig {
        lists: vec![
            WatchlistGroupConfig {
                id: SmolStr::new_static("main"),
                name: SmolStr::new_static("Main"),
                entries: vec![btc_key.clone(), eth_key.clone(), aapl_key.clone()],
                pinned: vec![eth_key.clone()],
                sort: None,
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("alt"),
                name: SmolStr::new_static("Alt"),
                entries: vec![aapl_key.clone()],
                pinned: vec![aapl_key.clone()],
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("main"),
    };

    let rig_srv = Arc::clone(&rig);
    let mut h = WidgetHarness::for_widget::<WatchlistWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_rt, services, _host| {
            register_rig(services, &rig_srv);
        },
    );
    assert!(h.spy.venue_requests().is_empty());

    h.click_a11y(accesskit::Role::Button, "Connect Binance");
    h.click_a11y(accesskit::Role::Button, "Connect Hyperliquid");
    h.click_a11y(accesskit::Role::Button, "Connect Longbridge");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests(),
        vec![
            VenueHostRequest::Connect(VenueId::Binance),
            VenueHostRequest::Connect(VenueId::Hyperliquid),
            VenueHostRequest::Connect(VenueId::Longbridge),
        ]
    );

    for cycle in 0..2 {
        let base_btc_subs = rig.subscribe_count(&btc_key);
        h.runtime
            .block_on(rig.hub.load(VenueId::Binance))
            .expect("load binance");
        h.sync_venue_directory(&rig.hub);
        h.bump_catalog();
        h.pump_until(Duration::from_secs(3), |harness| {
            harness.visible_texts().iter().any(|t| t.contains("65,000"))
        });
        assert!(rig.subscribe_count(&btc_key) > base_btc_subs);

        h.runtime.block_on(rig.hub.disconnect(VenueId::Binance));
        h.sync_venue_directory(&rig.hub);
        h.bump_catalog();
        h.pump_frames(4, 16.6);
        assert!(
            rig.producers
                .lock()
                .get(&btc_key)
                .and_then(|v| v.last())
                .is_some_and(|p| p.is_closed())
        );

        h.set_venue_needs_credentials(VenueId::Binance, true);
        h.pump_frames(2, 16.6);
        h.set_venue_needs_credentials(VenueId::Binance, false);
        h.pump_frames(2, 16.6);
        if cycle == 0 {
            assert_contains_text(h.window(), "Connect Binance");
        }

        let retained = h
            .manager
            .stage()
            .pane_widget_ref::<WatchlistWidget>(&h.primary_pane)
            .expect("wl")
            .config();
        assert_eq!(retained.lists.len(), 2);
        assert_eq!(
            retained.lists[0].entries,
            vec![btc_key.clone(), eth_key.clone(), aapl_key.clone()]
        );
        assert_eq!(retained.lists[0].pinned, vec![eth_key.clone()]);
        assert_eq!(retained.lists[1].entries, vec![aapl_key.clone()]);
        assert_eq!(retained.lists[1].pinned, vec![aapl_key.clone()]);
    }

    h.runtime
        .block_on(rig.hub.load(VenueId::Binance))
        .expect("reload binance");
    h.sync_venue_directory(&rig.hub);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("65,000"))
    });
    rig.push_ticker(
        &btc_key,
        make_ticker(
            btc_key.clone(),
            Some(5),
            "60000",
            "67123",
            "1100",
            Some("73835300"),
        ),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("67,123"))
    });
}
