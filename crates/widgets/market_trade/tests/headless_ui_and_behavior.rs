use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use accesskit::Role;
use app_config::{
    widget::{VersionedWidgetConfig, WidgetConfigSchemaVersion},
    workspace::{
        FollowGroup, InstrumentTabSpec, PaneContentSpec, PaneSpec, SplitOrientation,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
};
use app_config_provider::notification::ConfigNotification;
use i18n::language::codes::LanguageCode;
use market_participants_connector::{
    adapter::{
        request::ProtocolRequest,
        response::{NativeListing, NativeTrade, ProtocolEvent, ProtocolResponse},
    },
    catalog::{store::Catalog, test_support as catalog_ts},
    connector::{MarketParticipantsConnector, MarketParticipantsConnectorInput},
    error::MarketParticipantError,
    runtime::MarketParticipantNetworkSnapshot,
    test_support::{FakeMarketAdapter, definitions, subscription_channel},
};
use market_participants_model::{
    decimal::{Price, Quantity, Tick},
    identifier::{VenueId, VenueScopeId},
    listing::{
        route::{VenueListingKey, VenueRoute},
        venue::VenueListingId,
    },
    market::{
        selection::InstrumentSelection,
        units::{MarketTradeId, Side},
    },
    routing::CapabilityId,
};
use market_trade::{MarketTradeTabConfig, MarketTradeWidget};
use network::{
    error::NetworkError,
    transport::hub::{TransportHub, TransportPolicy},
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::sync::mpsc::UnboundedSender;
use ui_core::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
};
use ui_kit::theme::{Appearance, MarketColorScheme};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
        assert_region_changed, assert_region_non_uniform, find_node_by_a11y, find_node_by_text,
    },
};

type TradeSender = UnboundedSender<Result<ProtocolEvent, MarketParticipantError>>;

fn make_spot_entry(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    symbol: &str,
    price_tick: &str,
    qty_step: &str,
) -> (
    VenueListingKey,
    market_participants_connector::catalog::batch::CatalogEntry,
) {
    let instrument = catalog_ts::spot_token("binance", base, quote);
    let mut entry = catalog_ts::entry(route, instrument, symbol);
    entry.snapshot.rules.common.price.tick = price_tick.parse::<Tick>().expect("valid price tick");
    entry.snapshot.rules.common.quantity.step =
        qty_step.parse::<Quantity>().expect("valid qty step");
    let key = entry.listing.key.clone();
    (key, entry)
}

fn native_trade(id: u64, price: &str, qty: &str, side: Side, timestamp: i64) -> NativeTrade {
    NativeTrade {
        id: MarketTradeId::Numeric(id),
        price: price.parse::<Price>().expect("valid price"),
        quantity: qty.parse::<Quantity>().expect("valid qty"),
        side,
        timestamp,
    }
}

fn build_connector(
    rt: &tokio::runtime::Handle,
    adapter: Arc<FakeMarketAdapter>,
    load_entries: Option<(
        VenueRoute,
        Vec<market_participants_connector::catalog::batch::CatalogEntry>,
    )>,
) -> Arc<MarketParticipantsConnector> {
    let snapshot = Arc::new(MarketParticipantNetworkSnapshot::default());
    let notification = ConfigNotification::new(snapshot);
    let catalog = Arc::new(Catalog::new());
    let connector = MarketParticipantsConnector::new_with_fake_adapters(
        MarketParticipantsConnectorInput::new(
            Arc::new(TransportHub::new(TransportPolicy::default())),
            notification,
        )
        .with_runtime(rt.clone()),
        catalog,
        vec![adapter],
    )
    .expect("connector builds");
    if let Some((route, entries)) = load_entries {
        connector
            .load_fixture(&definitions(&[VenueId::Binance]), &[], &[(route, entries)])
            .expect("fixture loads");
    }
    Arc::new(connector)
}

fn tab_spec(selection: Option<InstrumentSelection>) -> InstrumentTabSpec {
    InstrumentTabSpec {
        id: TabId::generate(),
        selection,
        pinned: true,
        config: VersionedWidgetConfig::encode(&MarketTradeTabConfig).ok(),
    }
}

fn format_test_instrument(selection: &InstrumentSelection) -> SmolStr {
    let id = selection.listing.listing_id.as_str();
    let id_str: &str = id.as_ref();
    let tail: String = id_str
        .rsplit('/')
        .next()
        .unwrap_or(id_str)
        .chars()
        .take(6)
        .collect();
    SmolStr::new(format!("BIN:{tail}"))
}

#[test]
fn descriptor_and_config_roundtrip() {
    let desc = MarketTradeWidget::DESCRIPTOR;
    assert_eq!(desc.id.as_str(), "kytrix.market_trade");
    assert_eq!(desc.display_name_key, "widget.names.market_trade");
    assert_eq!(desc.category, WidgetCategory::Market);
    assert_eq!(desc.icon, ui_kit::kit::IconName::Activity);
    assert_eq!(desc.config_schema_version, WidgetConfigSchemaVersion::V1);
    assert_eq!(
        desc.instrument_role,
        InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(CapabilityId::MarketTrade))
    );

    let encoded = VersionedWidgetConfig::encode(&MarketTradeTabConfig).expect("encode config");
    assert_eq!(encoded.schema_version(), WidgetConfigSchemaVersion::V1);
    let decoded: MarketTradeTabConfig = encoded.decode();
    assert_eq!(decoded, MarketTradeTabConfig);

    let view_cfg: market_trade::view::MarketTradeConfig = MarketTradeTabConfig;
    assert_eq!(view_cfg, MarketTradeTabConfig);
}

#[test]
fn history_fetch_live_ws_merge_dedup_newest_first_cap_and_wheel_scroll() {
    let route = catalog_ts::spot_route();
    let (btc_key, btc_entry) = make_spot_entry(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let live_tx_slot: Arc<Mutex<Option<TradeSender>>> = Arc::new(Mutex::new(None));
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));

    let sub_listing = btc_key.clone();
    let sub_tx_slot = Arc::clone(&live_tx_slot);
    adapter.on_subscribe(move |_route, req| match req {
        ProtocolRequest::SubscribeTrades(_) => {
            let (tx, handle) = subscription_channel();
            let _ = tx.send(Ok(ProtocolEvent::Trade(NativeListing::new(
                sub_listing.clone(),
                native_trade(200, "67999.99", "2.500", Side::Buy, 1_700_000_200_000),
            ))));
            let _ = tx.send(Ok(ProtocolEvent::Trade(NativeListing::new(
                sub_listing.clone(),
                native_trade(201, "68111.25", "1.250", Side::Buy, 1_700_000_201_000),
            ))));
            *sub_tx_slot.lock() = Some(tx);
            Ok(handle)
        }
        other => panic!("unexpected subscribe request: {other:?}"),
    });

    let exec_listing = btc_key.clone();
    adapter.on_execute(move |_route, req| match req {
        ProtocolRequest::FetchTrades(query) => {
            assert_eq!(query.limit, 200);
            let mut history = Vec::with_capacity(200);
            for i in 1..=200_u64 {
                let price = format!("{}.50", 67_000 + i);
                let side = if i % 2 == 0 { Side::Buy } else { Side::Sell };
                history.push(NativeListing::new(
                    exec_listing.clone(),
                    native_trade(
                        i,
                        &price,
                        "0.500",
                        side,
                        1_700_000_000_000 + (i as i64) * 1_000,
                    ),
                ));
            }
            Ok(ProtocolResponse::Trades(history))
        }
        other => panic!("unexpected execute request: {other:?}"),
    });

    let adapter_for_setup = Arc::clone(&adapter);
    let route_for_setup = route.clone();
    let mut harness = WidgetTestHarness::for_tabbed_widget::<MarketTradeWidget>(
        vec![tab_spec(Some(btc_sel))],
        0,
        move |rt, services, host| {
            let connector = build_connector(
                rt,
                adapter_for_setup,
                Some((route_for_setup, vec![btc_entry])),
            );
            services.insert(connector);
            host.set_instrument_formatter(format_test_instrument);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68111.25"))
    });

    assert_contains_text(harness.window(), "Price (USDT)");
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "Time");
    assert_contains_text(harness.window(), "68111.25");
    assert_contains_text(harness.window(), "1.250");
    assert_contains_text(harness.window(), "67999.99");
    assert_not_contains_text(harness.window(), "67200.50");

    let top_node = find_node_by_text(harness.window(), "68111.25").expect("newest trade visible");
    let second_node =
        find_node_by_text(harness.window(), "67999.99").expect("deduped trade visible");
    assert!(
        top_node.y < second_node.y,
        "newest trade ({}) must render above older trade ({})",
        top_node.y,
        second_node.y
    );

    assert_has_a11y_role(harness.window(), Role::Grid, "Recent market trades");
    assert_has_a11y_role(harness.window(), Role::Row, "row 0");
    assert_no_visible_text_overlap(harness.window());

    let tx = live_tx_slot
        .lock()
        .as_ref()
        .expect("subscription sender active")
        .clone();
    tx.send(Ok(ProtocolEvent::Trade(NativeListing::new(
        btc_key.clone(),
        native_trade(202, "68250.75", "3.333", Side::Sell, 1_700_000_202_500),
    ))))
    .expect("send live trade");
    tx.send(Ok(ProtocolEvent::Trade(NativeListing::new(
        btc_key,
        native_trade(999, "50000.00", "9.999", Side::Buy, 1_699_999_000_000),
    ))))
    .expect("send stale trade");

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68250.75"))
    });
    assert_contains_text(harness.window(), "3.333");
    assert_not_contains_text(harness.window(), "50000.00");

    let newest_node = find_node_by_text(harness.window(), "68250.75").expect("live top trade");
    let prev_node = find_node_by_text(harness.window(), "68111.25").expect("previous top trade");
    assert!(newest_node.y < prev_node.y);

    let idle = harness.pump_until_idle(60);
    assert!(idle.idle);

    let grid_node =
        find_node_by_a11y(harness.window(), Role::Grid, "Recent market trades").expect("grid node");
    let grid_rect = LogicalRect::new(
        px(grid_node.x),
        px(grid_node.y),
        px(grid_node.width),
        px(grid_node.height),
    );
    let before_scroll = harness.readback();
    assert_region_non_uniform(&before_scroll, grid_rect);

    harness.wheel_px(
        grid_node.x + grid_node.width * 0.5,
        grid_node.y + grid_node.height * 0.5,
        0.0,
        5200.0,
        Modifiers::empty(),
    );
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), "68250.75");
    assert_contains_text(harness.window(), "67003.50");
    assert_not_contains_text(harness.window(), "67001.50");
    assert_not_contains_text(harness.window(), "67002.50");

    let after_scroll = harness.readback();
    assert_region_changed(&before_scroll, &after_scroll, grid_rect, 0.01);

    harness.wheel_px(
        grid_node.x + grid_node.width * 0.5,
        grid_node.y + grid_node.height * 0.5,
        0.0,
        -6000.0,
        Modifiers::empty(),
    );
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "68250.75");

    harness.run_standard_ui_gates();
    let final_idle = harness.pump_until_idle(60);
    assert!(final_idle.idle);
}

#[test]
fn buy_sell_coloring_market_scheme_timezone_and_locale_switching() {
    let route = catalog_ts::spot_route();
    let (btc_key, btc_entry) = make_spot_entry(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let live_tx_slot: Arc<Mutex<Option<TradeSender>>> = Arc::new(Mutex::new(None));
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));

    let sub_tx_slot = Arc::clone(&live_tx_slot);
    adapter.on_subscribe(move |_route, _req| {
        let (tx, handle) = subscription_channel();
        *sub_tx_slot.lock() = Some(tx);
        Ok(handle)
    });

    let exec_listing = btc_key.clone();
    adapter.on_execute(move |_route, _req| {
        Ok(ProtocolResponse::Trades(vec![
            NativeListing::new(
                exec_listing.clone(),
                native_trade(1, "100.10", "1.000", Side::Buy, 1_700_000_000_456),
            ),
            NativeListing::new(
                exec_listing.clone(),
                native_trade(2, "99.90", "2.000", Side::Sell, 1_700_000_000_123),
            ),
            NativeListing::new(
                exec_listing.clone(),
                native_trade(3, "98.50", "0.500", Side::Buy, i64::MAX),
            ),
        ]))
    });

    let adapter_for_setup = Arc::clone(&adapter);
    let route_for_setup = route.clone();
    let mut harness = WidgetTestHarness::for_tabbed_widget::<MarketTradeWidget>(
        vec![tab_spec(Some(btc_sel))],
        0,
        move |rt, services, host| {
            let connector = build_connector(
                rt,
                adapter_for_setup,
                Some((route_for_setup, vec![btc_entry])),
            );
            services.insert(connector);
            host.set_instrument_formatter(format_test_instrument);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("100.10"))
    });

    assert_contains_text(harness.window(), "22:13:20.456");
    assert_contains_text(harness.window(), "22:13:20.123");
    assert_contains_text(harness.window(), "--:--:--.---");

    let intl_theme = harness.host.current_theme(&harness.headless.app.reactive);
    let buy_node = find_node_by_text(harness.window(), "100.10").expect("buy price node");
    let sell_node = find_node_by_text(harness.window(), "99.90").expect("sell price node");
    let buy_color = harness
        .window()
        .texts
        .get(buy_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("buy style")
        .color;
    let sell_color = harness
        .window()
        .texts
        .get(sell_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("sell style")
        .color;
    assert_eq!(buy_color, intl_theme.palette.market_up);
    assert_eq!(sell_color, intl_theme.palette.market_down);
    assert_ne!(buy_color, sell_color);

    let before_scheme = harness.readback();
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut cfg = harness.host.theme.get_untracked(reactive).config;
        cfg.market_scheme = MarketColorScheme::Asia;
        harness.host.theme.set_config(reactive, cfg);
        harness
            .manager
            .refresh_theme_or_locale(window, reactive, &harness.host);
    }
    harness.pump_frame(16.6);
    let asia_theme = harness.host.current_theme(&harness.headless.app.reactive);
    let buy_asia_node = find_node_by_text(harness.window(), "100.10").expect("buy asia node");
    let sell_asia_node = find_node_by_text(harness.window(), "99.90").expect("sell asia node");
    let buy_asia_color = harness
        .window()
        .texts
        .get(buy_asia_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("buy asia style")
        .color;
    let sell_asia_color = harness
        .window()
        .texts
        .get(sell_asia_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("sell asia style")
        .color;
    assert_eq!(buy_asia_color, asia_theme.palette.market_up);
    assert_eq!(sell_asia_color, asia_theme.palette.market_down);
    assert_eq!(buy_asia_color, sell_color);
    let after_scheme = harness.readback();
    let buy_rect = LogicalRect::new(
        px((buy_node.x - 4.0).max(0.0)),
        px((buy_node.y - 4.0).max(0.0)),
        px(buy_node.width + 8.0),
        px(buy_node.height + 8.0),
    );
    assert_region_changed(&before_scheme, &after_scheme, buy_rect, 0.05);

    harness.set_appearance(Appearance::Light);
    let light_theme = harness.host.current_theme(&harness.headless.app.reactive);
    let buy_light_node = find_node_by_text(harness.window(), "100.10").expect("buy light node");
    let buy_light_color = harness
        .window()
        .texts
        .get(buy_light_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("buy light style")
        .color;
    assert_eq!(buy_light_color, light_theme.palette.market_up);
    harness.set_appearance(Appearance::Dark);

    let utc_plus_8 = UtcOffset::from_hms(8, 0, 0).expect("valid utc+8");
    harness.set_time_zone(utc_plus_8);
    assert_not_contains_text(harness.window(), "22:13:20.456");
    assert_contains_text(harness.window(), "06:13:20.456");
    assert_contains_text(harness.window(), "06:13:20.123");

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "价格（USDT）");
    assert_contains_text(harness.window(), "数量（BTC）");
    assert_contains_text(harness.window(), "时间");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(LanguageCode::En);
    assert_contains_text(harness.window(), "Price (USDT)");
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "Time");

    harness.set_reduce_motion(true);
    let tx = live_tx_slot.lock().as_ref().expect("tx active").clone();
    tx.send(Ok(ProtocolEvent::Trade(NativeListing::new(
        btc_key,
        native_trade(4, "101.25", "0.750", Side::Buy, i64::MAX - 1),
    ))))
    .expect("send trade");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("101.25"))
    });
    let next = harness.pump_frame(16.6);
    assert!(next.idle, "reduce_motion should settle immediately to idle");
}

#[test]
fn multi_tab_switching_warm_cache_restore_and_follow_group_sync() {
    let route = catalog_ts::spot_route();
    let (btc_key, btc_entry) = make_spot_entry(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (eth_key, eth_entry) = make_spot_entry(&route, "ETH", "USDT", "ETHUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };
    let eth_sel = InstrumentSelection {
        listing: eth_key.clone(),
    };

    let active_senders: Arc<Mutex<Vec<TradeSender>>> = Arc::new(Mutex::new(Vec::new()));
    let stall_btc_refresh = Arc::new(AtomicBool::new(false));
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));

    let senders_for_sub = Arc::clone(&active_senders);
    adapter.on_subscribe(move |_route, _req| {
        let (tx, handle) = subscription_channel();
        senders_for_sub.lock().push(tx);
        Ok(handle)
    });

    let btc_for_exec = btc_key.clone();
    let eth_for_exec = eth_key.clone();
    let stall_flag = Arc::clone(&stall_btc_refresh);
    adapter.on_execute(move |_route, req| match req {
        ProtocolRequest::FetchTrades(query) if query.listing == btc_for_exec => {
            if stall_flag.load(Ordering::Acquire) {
                return Err(MarketParticipantError::Timeout {
                    operation: SmolStr::new_static("fetch_trades"),
                    timeout_ms: 1000,
                });
            }
            Ok(ProtocolResponse::Trades(vec![NativeListing::new(
                btc_for_exec.clone(),
                native_trade(10, "67500.00", "1.500", Side::Buy, 1_700_000_010_000),
            )]))
        }
        ProtocolRequest::FetchTrades(query) if query.listing == eth_for_exec => {
            Ok(ProtocolResponse::Trades(vec![NativeListing::new(
                eth_for_exec.clone(),
                native_trade(20, "3420.50", "8.250", Side::Sell, 1_700_000_020_000),
            )]))
        }
        other => panic!("unexpected execute: {other:?}"),
    });

    let mut registry = WidgetRegistry::new();
    registry
        .register_tabbed::<MarketTradeWidget>()
        .expect("register widget");

    let tab_btc = tab_spec(Some(btc_sel.clone()));
    let tab_btc_id = tab_btc.id.clone();
    let tab_eth = tab_spec(Some(eth_sel.clone()));
    let tab_eth_id = tab_eth.id.clone();

    let pane_a = PaneId::generate();
    let pane_b = PaneId::generate();
    let ws1_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws1_id.clone(),
            name: SmolStr::new_static("Desk 1"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: app_config::workspace::SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::TabbedWidget {
                            widget_id: SmolStr::new_static("kytrix.market_trade"),
                            tabs: vec![tab_btc, tab_eth],
                            active_tab: 0,
                        },
                        follow_group: Some(FollowGroup::GROUP_1),
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_b.clone(),
                        content: PaneContentSpec::TabbedWidget {
                            widget_id: SmolStr::new_static("kytrix.market_trade"),
                            tabs: vec![tab_spec(Some(btc_sel.clone()))],
                            active_tab: 0,
                        },
                        follow_group: Some(FollowGroup::GROUP_1),
                    },
                }),
            },
        }],
    };

    let adapter_for_setup = Arc::clone(&adapter);
    let route_for_setup = route.clone();
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, host| {
            let connector = build_connector(
                rt,
                adapter_for_setup,
                Some((route_for_setup, vec![btc_entry, eth_entry])),
            );
            services.insert(connector);
            host.set_instrument_formatter(format_test_instrument);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("67500.00"))
    });
    assert_contains_text(harness.window(), "Amount (BTC)");

    let initial_sender_count = active_senders.lock().len();
    assert!(initial_sender_count >= 2);

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().activate_tab(
            &pane_a,
            &tab_eth_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("3420.50"))
    });
    assert_contains_text(harness.window(), "Amount (ETH)");

    let pane_b_tabs = harness
        .manager
        .stage()
        .pane_tab_headers(&pane_b, &harness.host)
        .expect("pane b tabs");
    assert!(
        pane_b_tabs
            .iter()
            .any(|t| t.active && t.selection == Some(eth_sel.clone())),
        "pane B in FollowGroup 1 must follow pane A to ETHUSDT"
    );

    stall_btc_refresh.store(true, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().activate_tab(
            &pane_a,
            &tab_btc_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness
        .headless
        .step_window(harness.win, 16.6)
        .expect("frame 1");
    assert_contains_text(harness.window(), "67500.00");
    assert_contains_text(harness.window(), "Amount (BTC)");

    stall_btc_refresh.store(false, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let _ws2 = harness
            .manager
            .add_workspace(
                SmolStr::new_static("Desk 2"),
                window,
                reactive,
                &harness.registry,
                &harness.host,
            )
            .expect("add workspace");
    }
    harness.pump_until_idle(30);
    assert_eq!(harness.manager.warm_cache().cached_workspace_count(), 1);

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while active_senders.lock().iter().any(|tx| !tx.is_closed())
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        active_senders.lock().iter().all(UnboundedSender::is_closed),
        "all background streams must cancel cleanly on workspace switch"
    );

    stall_btc_refresh.store(true, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws1_id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness
        .headless
        .step_window(harness.win, 16.6)
        .expect("warm frame 1");
    assert_contains_text(harness.window(), "67500.00");

    let poly_sel = InstrumentSelection {
        listing: VenueListingKey::new(
            VenueRoute::new(
                VenueId::Polymarket,
                VenueScopeId::new("predict").expect("scope"),
            ),
            VenueListingId::from_identity_value(&format!("listing-id/v1/{}", "1".repeat(64)))
                .expect("id"),
        ),
    };
    let tabs_before = harness
        .manager
        .stage()
        .pane_tab_headers(&pane_a, &harness.host)
        .expect("tabs before");
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness.manager.stage_mut().with_pane_widget(
            &pane_b,
            window,
            reactive,
            &harness.host,
            |_w, ctx| {
                ctx.publish_follow(poly_sel);
            },
        );
    }
    harness.pump_frame(16.6);
    let tabs_after = harness
        .manager
        .stage()
        .pane_tab_headers(&pane_a, &harness.host)
        .expect("tabs after");
    assert_eq!(tabs_before, tabs_after);

    let settled = harness.pump_until_idle(60);
    assert!(settled.idle);
}

#[test]
fn empty_unloaded_no_selection_and_error_retry_recovery() {
    let route = catalog_ts::spot_route();
    let (btc_key, btc_entry) = make_spot_entry(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    let connector_slot: Arc<Mutex<Option<Arc<MarketParticipantsConnector>>>> =
        Arc::new(Mutex::new(None));
    let connector_slot_setup = Arc::clone(&connector_slot);
    let adapter_setup = Arc::clone(&adapter);

    let mut unloaded_harness = WidgetTestHarness::for_tabbed_widget::<MarketTradeWidget>(
        vec![tab_spec(None)],
        0,
        move |rt, services, host| {
            let connector = build_connector(rt, adapter_setup, None);
            *connector_slot_setup.lock() = Some(Arc::clone(&connector));
            services.insert(connector);
            host.set_instrument_formatter(format_test_instrument);
        },
    );

    assert_contains_text(unloaded_harness.window(), "supported market participant");
    assert_no_visible_text_overlap(unloaded_harness.window());

    connector_slot
        .lock()
        .as_ref()
        .expect("connector")
        .load_fixture(
            &definitions(&[VenueId::Binance]),
            &[],
            &[(route.clone(), vec![btc_entry.clone()])],
        )
        .expect("load fixture");
    unloaded_harness.bump_catalog();
    unloaded_harness.pump_frame(16.6);

    assert_contains_text(
        unloaded_harness.window(),
        "Select an instrument from the picker in the top left",
    );
    unloaded_harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(
        unloaded_harness.window(),
        "请从左上角的标的物选择器中选择标的",
    );
    let idle = unloaded_harness.pump_until_idle(30);
    assert!(idle.idle);

    let fail_mode = Arc::new(AtomicUsize::new(0));
    let live_tx_slot: Arc<Mutex<Option<TradeSender>>> = Arc::new(Mutex::new(None));
    let retry_adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));

    let sub_tx_slot = Arc::clone(&live_tx_slot);
    retry_adapter.on_subscribe(move |_route, _req| {
        let (tx, handle) = subscription_channel();
        *sub_tx_slot.lock() = Some(tx);
        Ok(handle)
    });

    let exec_mode = Arc::clone(&fail_mode);
    let exec_key = btc_key.clone();
    retry_adapter.on_execute(
        move |req_route, _req| match exec_mode.load(Ordering::Acquire) {
            0 => Err(MarketParticipantError::ConnectionFailed {
                route: req_route,
                endpoint: SmolStr::new_static("https://api.binance.com"),
                source: NetworkError::Io {
                    message: SmolStr::new_static("connection reset"),
                },
            }),
            1 => Ok(ProtocolResponse::Trades(Vec::new())),
            _ => Ok(ProtocolResponse::Trades(vec![NativeListing::new(
                exec_key.clone(),
                native_trade(55, "69000.25", "0.420", Side::Buy, 1_700_000_055_000),
            )])),
        },
    );

    let retry_adapter_setup = Arc::clone(&retry_adapter);
    let route_setup = route;
    let mut harness = WidgetTestHarness::for_tabbed_widget::<MarketTradeWidget>(
        vec![tab_spec(Some(btc_sel))],
        0,
        move |rt, services, host| {
            let connector = build_connector(
                rt,
                retry_adapter_setup,
                Some((route_setup, vec![btc_entry])),
            );
            services.insert(connector);
            host.set_instrument_formatter(format_test_instrument);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(harness.window(), "connection reset");
    assert_has_a11y_role(harness.window(), Role::Button, "Retry");
    assert_not_blank(&harness.readback());

    fail_mode.store(1, Ordering::Release);
    harness.click_text("Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "暂无数据");
    harness.set_language(LanguageCode::En);

    let tx = live_tx_slot.lock().as_ref().expect("tx").clone();
    tx.send(Ok(ProtocolEvent::Trade(NativeListing::new(
        btc_key,
        native_trade(56, "69123.45", "1.111", Side::Sell, 1_700_000_056_000),
    ))))
    .expect("send trade from empty");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("69123.45"))
    });
    assert_contains_text(harness.window(), "1.111");

    tx.send(Err(MarketParticipantError::Timeout {
        operation: SmolStr::new_static("trades_stream"),
        timeout_ms: 5000,
    }))
    .expect("send stream error");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(harness.window(), "69123.45");

    fail_mode.store(2, Ordering::Release);
    harness.click_text("Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("69000.25"))
    });
    assert_not_contains_text(harness.window(), "Retry");
    assert_no_visible_text_overlap(harness.window());

    let final_idle = harness.pump_until_idle(60);
    assert!(final_idle.idle);
}
