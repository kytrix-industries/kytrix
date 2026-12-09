use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use app_config::{
    widget::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion},
    workspace::{
        FollowGroup, InstrumentTabSpec, PaneContentSpec, PaneSpec, SplitOrientation,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceLayout, WorkspacesDocument,
    },
};
use app_config_provider::notification::ConfigNotification;
use i18n::language::codes::LanguageCode;
use market_participants_connector::{
    adapter::{
        request::ProtocolRequest,
        response::{
            NativeListing, NativeOrderBook, NativeOrderBookUpdate, ProtocolEvent, ProtocolResponse,
        },
        r#trait::AdapterLimits,
    },
    catalog::{batch::CatalogEntry, store::Catalog, test_support as cat},
    connector::{MarketParticipantsConnector, MarketParticipantsConnectorInput},
    error::MarketParticipantError,
    runtime::MarketParticipantNetworkSnapshot,
    test_support::{FakeMarketAdapter, definitions, subscription_channel},
};
use market_participants_model::{
    decimal::{Price, Quantity, Tick},
    identifier::VenueId,
    listing::{route::VenueListingKey, rules::ListingPrecision},
    market::{
        book::{ListingOrderBook, ListingOrderBookLevel, ListingOrderBookUpdate, MarketSequence},
        price::MarketPrice,
        selection::InstrumentSelection,
        units::{MarketQuantity, QuantityUnit},
    },
};
use network::transport::hub::{TransportHub, TransportPolicy};
use order_book::{
    OrderBookTabConfig, OrderBookWidget,
    book::{OrderBookEngine, TickDirection},
    view::OrderBookConfig,
};
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::sync::mpsc::UnboundedSender;
use ui_core::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
};
use ui_kit::theme::Appearance;
use widget::{
    identity::{PaneId, TabId, WorkspaceId},
    pane::{SplitPlacement, StageEnv},
    registry::WidgetRegistry,
    test_support::{
        WidgetTestHarness, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
        assert_region_changed, assert_region_non_uniform, find_node_by_a11y,
    },
};

type EventSender = UnboundedSender<Result<ProtocolEvent, MarketParticipantError>>;

fn parse_price(text: &str) -> Price {
    text.parse().expect("valid price")
}

fn parse_qty(text: &str) -> Quantity {
    text.parse().expect("valid quantity")
}

fn parse_tick(text: &str) -> Tick {
    text.parse().expect("valid tick")
}

fn native_levels<T: serde::de::DeserializeOwned>(pairs: &[(&str, &str)]) -> Vec<T> {
    pairs
        .iter()
        .map(|(price, quantity)| {
            serde_json::from_value(serde_json::json!({
                "price": price,
                "quantity": quantity,
            }))
            .expect("decode native level")
        })
        .collect()
}

fn spot_entry(
    route: &market_participants_model::listing::route::VenueRoute,
    base: &str,
    quote: &str,
    symbol: &str,
    price_tick: &str,
    qty_step: &str,
) -> CatalogEntry {
    let mut entry = cat::entry(route, cat::spot_token("binance", base, quote), symbol);
    entry.snapshot.rules.common.price.tick = parse_tick(price_tick);
    entry.snapshot.rules.common.quantity.step = parse_qty(qty_step);
    entry
}

fn build_connector(
    runtime: &tokio::runtime::Handle,
    adapter: Arc<FakeMarketAdapter>,
    entries: Vec<CatalogEntry>,
) -> Arc<MarketParticipantsConnector> {
    let transport = Arc::new(TransportHub::new(TransportPolicy::default()));
    let snapshot = ConfigNotification::new(Arc::new(MarketParticipantNetworkSnapshot::default()));
    let catalog = Arc::new(Catalog::new());
    let connector = MarketParticipantsConnector::new_with_fake_adapters(
        MarketParticipantsConnectorInput::new(transport, snapshot).with_runtime(runtime.clone()),
        catalog,
        vec![adapter],
    )
    .expect("build connector");
    if !entries.is_empty() {
        let route = cat::spot_route();
        connector
            .load_fixture(&definitions(&[VenueId::Binance]), &[], &[(route, entries)])
            .expect("load fixture");
    }
    Arc::new(connector)
}

fn tab_spec(
    selection: Option<InstrumentSelection>,
    config: &OrderBookTabConfig,
) -> InstrumentTabSpec {
    InstrumentTabSpec {
        id: TabId::generate(),
        selection,
        pinned: true,
        config: Some(VersionedWidgetConfig::encode(config).expect("encode config")),
    }
}

fn raw_tab_spec(selection: Option<InstrumentSelection>, payload_json: &str) -> InstrumentTabSpec {
    let config: VersionedWidgetConfig = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "payload": payload_json,
    }))
    .expect("decode versioned config");
    InstrumentTabSpec {
        id: TabId::generate(),
        selection,
        pinned: true,
        config: Some(config),
    }
}

fn extract_first_tab_config(doc: &WorkspacesDocument) -> OrderBookTabConfig {
    let entry = doc.entries.first().expect("workspace entry");
    let WorkspaceLayout::Pane { pane } = &entry.layout else {
        panic!("expected single pane layout");
    };
    let PaneContentSpec::TabbedWidget { tabs, .. } = &pane.content else {
        panic!("expected tabbed widget");
    };
    let encoded = tabs[0].config.clone().expect("encoded tab config");
    encoded.decode::<OrderBookTabConfig>()
}

fn make_listing_level(
    price: &str,
    qty: &str,
    quote_symbol: &str,
    base_symbol: &str,
) -> ListingOrderBookLevel {
    ListingOrderBookLevel {
        price: MarketPrice {
            value: parse_price(price),
            quote_asset: cat::token("binance", quote_symbol),
            basis: market_participants_model::listing::venue::PriceBasis::PerAssetUnit,
        },
        quantity: MarketQuantity {
            value: parse_qty(qty),
            unit: QuantityUnit::AssetUnits {
                asset: cat::token("binance", base_symbol),
            },
        },
    }
}

fn click_exact_option(harness: &mut WidgetTestHarness, label: &str) {
    let node = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ListBoxOption)
                && n.a11y_label.as_deref() == Some(label)
        })
        .unwrap_or_else(|| {
            panic!(
                "no visible ListBoxOption with exact label {label:?}; texts: {:?}",
                harness.visible_texts()
            )
        });
    harness.click(node.x + node.width * 0.5, node.y + node.height * 0.5);
}

#[test]
fn pure_book_engine_grouping_cap_mid_spread_tick_and_imbalance() {
    let route = cat::spot_route();
    let listing = cat::listing_key(&route, "BTCUSDT");
    let precision = ListingPrecision {
        price_tick: parse_tick("0.01"),
        quantity_tick: parse_tick("0.001"),
    };

    let mut engine = OrderBookEngine::new();
    let empty = engine.group(precision, 1, 25);
    assert!(empty.is_empty);
    assert_eq!(empty.mid_price, None);
    assert_eq!(empty.spread, None);
    assert_eq!(empty.tick_direction, TickDirection::Flat);
    assert!((empty.bid_ratio - 0.5).abs() < 1e-6);
    assert!((empty.ask_ratio - 0.5).abs() < 1e-6);

    let mut asks = Vec::with_capacity(5_050);
    let mut bids = Vec::with_capacity(5_050);
    for i in 1..=5_050u64 {
        let ask_p = format!("{:.2}", 100.0 + (i as f64) * 0.01);
        let bid_p = format!("{:.3}", 100.0 - (i as f64) * 0.005);
        asks.push(make_listing_level(&ask_p, "1.000", "USDT", "BTC"));
        bids.push(make_listing_level(&bid_p, "1.000", "USDT", "BTC"));
    }
    let big_snap = ListingOrderBook {
        listing: listing.clone(),
        sequence: MarketSequence::Numeric(1),
        timestamp: Some(1_700_000_000_000),
        bids,
        asks,
    };
    engine.apply_snapshot(&big_snap);
    assert_eq!(engine.raw_ask_count(), 5_000);
    assert_eq!(engine.raw_bid_count(), 5_000);
    assert_eq!(engine.best_ask(), Some(parse_price("100.01")));
    assert_eq!(engine.best_bid(), Some(parse_price("99.995")));

    let grouped_snap = ListingOrderBook {
        listing: listing.clone(),
        sequence: MarketSequence::Numeric(10),
        timestamp: Some(1_700_000_001_000),
        asks: vec![
            make_listing_level("100.01", "2.000", "USDT", "BTC"),
            make_listing_level("100.45", "3.000", "USDT", "BTC"),
            make_listing_level("101.00", "5.000", "USDT", "BTC"),
            make_listing_level("101.05", "1.000", "USDT", "BTC"),
        ],
        bids: vec![
            make_listing_level("99.95", "4.000", "USDT", "BTC"),
            make_listing_level("99.10", "6.000", "USDT", "BTC"),
            make_listing_level("99.00", "2.000", "USDT", "BTC"),
            make_listing_level("98.80", "3.000", "USDT", "BTC"),
        ],
    };
    engine.clear();
    engine.apply_snapshot(&grouped_snap);
    assert_eq!(engine.tick_direction(), TickDirection::Flat);

    let grouped = engine.group(precision, 100, 25);
    assert_eq!(grouped.asks.len(), 2);
    assert_eq!(grouped.asks[0].price, parse_price("101"));
    assert_eq!(grouped.asks[0].amount, parse_qty("10"));
    assert_eq!(grouped.asks[0].total, parse_qty("10"));
    assert_eq!(grouped.asks[1].price, parse_price("102"));
    assert_eq!(grouped.asks[1].amount, parse_qty("1"));
    assert_eq!(grouped.asks[1].total, parse_qty("11"));

    assert_eq!(grouped.bids.len(), 2);
    assert_eq!(grouped.bids[0].price, parse_price("99"));
    assert_eq!(grouped.bids[0].amount, parse_qty("12"));
    assert_eq!(grouped.bids[0].total, parse_qty("12"));
    assert_eq!(grouped.bids[1].price, parse_price("98"));
    assert_eq!(grouped.bids[1].amount, parse_qty("3"));
    assert_eq!(grouped.bids[1].total, parse_qty("15"));

    assert_eq!(grouped.mid_price, Some(parse_price("99.98")));
    assert_eq!(grouped.spread, Some(parse_price("0.06")));
    assert!((grouped.bid_ratio - (15.0 / 26.0)).abs() < 1e-4);
    assert!((grouped.ask_ratio - (11.0 / 26.0)).abs() < 1e-4);

    let up_update = ListingOrderBookUpdate {
        listing: listing.clone(),
        snapshot: false,
        first_sequence: MarketSequence::Numeric(11),
        last_sequence: MarketSequence::Numeric(11),
        previous_sequence: Some(MarketSequence::Numeric(10)),
        timestamp: Some(1_700_000_002_000),
        asks: vec![make_listing_level("100.01", "0", "USDT", "BTC")],
        bids: vec![],
    };
    let (_, tick_up) = engine.apply_update(&up_update);
    assert_eq!(tick_up, Some(TickDirection::Up));
    assert_eq!(engine.tick_direction(), TickDirection::Up);

    let down_update = ListingOrderBookUpdate {
        listing,
        snapshot: false,
        first_sequence: MarketSequence::Numeric(12),
        last_sequence: MarketSequence::Numeric(12),
        previous_sequence: Some(MarketSequence::Numeric(11)),
        timestamp: Some(1_700_000_003_000),
        asks: vec![make_listing_level("100.00", "2.000", "USDT", "BTC")],
        bids: vec![make_listing_level("99.95", "0", "USDT", "BTC")],
    };
    let (_, tick_down) = engine.apply_update(&down_update);
    assert_eq!(tick_down, Some(TickDirection::Down));
    assert_eq!(engine.tick_direction(), TickDirection::Down);

    assert_eq!(
        OrderBookConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );
    let mut cfg = OrderBookTabConfig {
        price_multiplier: 3,
        window_size: 42,
    };
    assert!(cfg.normalize(None));
    assert_eq!(cfg, OrderBookTabConfig::default());
    assert!(cfg.normalize(Some(20)));
    assert_eq!(cfg.window_size, 20);
    assert!(!cfg.normalize(Some(20)));
}

#[test]
fn ws_first_snapshot_sync_buffered_retry_live_delta_gap_resync_and_ui_gates() {
    let route = cat::spot_route();
    let btc_entry = spot_entry(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_key = btc_entry.listing.key.clone();
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let order_log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let fetch_count = Arc::new(AtomicUsize::new(0));
    let ws_sender: Arc<Mutex<Option<EventSender>>> = Arc::new(Mutex::new(None));

    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));

    {
        let order_log = Arc::clone(&order_log);
        let ws_sender = Arc::clone(&ws_sender);
        let btc_key = btc_key.clone();
        adapter.on_subscribe(move |_route, req| {
            assert!(matches!(req, ProtocolRequest::SubscribeOrderBook(_)));
            order_log.lock().unwrap().push("subscribe");
            let (tx, handle) = subscription_channel();
            let buffered_delta = NativeOrderBookUpdate {
                snapshot: false,
                first_sequence: MarketSequence::Numeric(105),
                last_sequence: MarketSequence::Numeric(105),
                previous_sequence: Some(MarketSequence::Numeric(104)),
                timestamp: Some(1_700_000_000_100),
                asks: native_levels(&[("50001.20", "4.500")]),
                bids: native_levels(&[("49999.80", "5.250")]),
            };
            let _ = tx.send(Ok(ProtocolEvent::OrderBook(NativeListing::new(
                btc_key.clone(),
                buffered_delta,
            ))));
            *ws_sender.lock().unwrap() = Some(tx);
            Ok(handle)
        });
    }

    {
        let order_log = Arc::clone(&order_log);
        let fetch_count = Arc::clone(&fetch_count);
        let btc_key = btc_key.clone();
        adapter.on_execute(move |_route, req| {
            assert!(matches!(req, ProtocolRequest::FetchOrderBook(_)));
            order_log.lock().unwrap().push("fetch");
            let call = fetch_count.fetch_add(1, Ordering::AcqRel) + 1;
            let book = match call {
                1 => NativeOrderBook {
                    sequence: MarketSequence::Numeric(100),
                    timestamp: Some(1_700_000_000_000),
                    asks: native_levels(&[("50001.00", "1.000")]),
                    bids: native_levels(&[("49999.00", "1.000")]),
                },
                2 => {
                    let mut ask_pairs = Vec::with_capacity(20);
                    let mut bid_pairs = Vec::with_capacity(20);
                    for i in 0..20 {
                        ask_pairs.push((
                            format!("{:.2}", 50001.00 + (i as f64) * 0.10),
                            format!("{:.3}", 1.0 + (i as f64) * 0.25),
                        ));
                        bid_pairs.push((
                            format!("{:.2}", 49999.50 - (i as f64) * 0.10),
                            format!("{:.3}", 1.5 + (i as f64) * 0.20),
                        ));
                    }
                    let ask_refs: Vec<(&str, &str)> = ask_pairs
                        .iter()
                        .map(|(p, q)| (p.as_str(), q.as_str()))
                        .collect();
                    let bid_refs: Vec<(&str, &str)> = bid_pairs
                        .iter()
                        .map(|(p, q)| (p.as_str(), q.as_str()))
                        .collect();
                    NativeOrderBook {
                        sequence: MarketSequence::Numeric(104),
                        timestamp: Some(1_700_000_000_050),
                        asks: native_levels(&ask_refs),
                        bids: native_levels(&bid_refs),
                    }
                }
                _ => NativeOrderBook {
                    sequence: MarketSequence::Numeric(200),
                    timestamp: Some(1_700_000_005_000),
                    asks: native_levels(&[("52001.00", "2.000"), ("52002.00", "3.000")]),
                    bids: native_levels(&[("51999.00", "4.000"), ("51998.00", "2.500")]),
                },
            };
            Ok(ProtocolResponse::OrderBook(NativeListing::new(
                btc_key.clone(),
                book,
            )))
        });
    }

    let tabs = vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())];
    let mut harness = WidgetTestHarness::for_tabbed_widget::<OrderBookWidget>(
        tabs,
        0,
        move |runtime, services, _host| {
            let connector = build_connector(runtime, adapter, vec![btc_entry]);
            services.insert(connector);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50001.20"))
    });
    harness.pump_until_idle(60);

    let log = order_log.lock().unwrap().clone();
    assert!(log.len() >= 3);
    assert_eq!(log[0], "subscribe");
    assert_eq!(log[1], "fetch");
    assert_eq!(log[2], "fetch");

    assert_contains_text(harness.window(), "Price (USDT)");
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "Total (BTC)");
    assert_contains_text(harness.window(), "50001.20");
    assert_contains_text(harness.window(), "49999.80");
    assert_contains_text(harness.window(), "Spread 1.20");
    assert_no_visible_text_overlap(harness.window());

    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Table,
        "Live market depth",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::List, "Asks");
    assert_has_a11y_role(harness.window(), accesskit::Role::List, "Bids");
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Mid price");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Meter,
        "Order book imbalance",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "Order book price grouping",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "Order book visible rows",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Price (USDT)",
    );

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_container);
    let before_delta_img = harness.readback();
    assert_not_blank(&before_delta_img);
    assert_region_non_uniform(&before_delta_img, pane_rect);

    let tx = ws_sender.lock().unwrap().clone().expect("active ws sender");
    let live_delta = NativeOrderBookUpdate {
        snapshot: false,
        first_sequence: MarketSequence::Numeric(106),
        last_sequence: MarketSequence::Numeric(106),
        previous_sequence: Some(MarketSequence::Numeric(105)),
        timestamp: Some(1_700_000_001_000),
        asks: native_levels(&[("50001.00", "0")]),
        bids: native_levels(&[("50000.40", "150.000")]),
    };
    tx.send(Ok(ProtocolEvent::OrderBook(NativeListing::new(
        btc_key.clone(),
        live_delta,
    ))))
    .expect("send live delta");

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("50000.40"))
    });
    harness.pump_until_idle(60);

    let after_delta_img = harness.readback();
    assert_region_changed(&before_delta_img, &after_delta_img, pane_rect, 0.001);
    assert_no_visible_text_overlap(harness.window());

    let bids_node =
        find_node_by_a11y(harness.window(), accesskit::Role::List, "Bids").expect("bids list node");
    harness.wheel_px(
        bids_node.x + bids_node.width * 0.5,
        bids_node.y + bids_node.height * 0.5,
        0.0,
        120.0,
        Modifiers::empty(),
    );
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());

    let gap_delta = NativeOrderBookUpdate {
        snapshot: false,
        first_sequence: MarketSequence::Numeric(200),
        last_sequence: MarketSequence::Numeric(200),
        previous_sequence: Some(MarketSequence::Numeric(199)),
        timestamp: Some(1_700_000_004_000),
        asks: native_levels(&[("52001.00", "2.000")]),
        bids: native_levels(&[("51999.00", "4.000")]),
    };
    tx.send(Ok(ProtocolEvent::OrderBook(NativeListing::new(
        btc_key, gap_delta,
    ))))
    .expect("send gap delta");

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("52001.00"))
    });
    assert!(fetch_count.load(Ordering::Acquire) >= 3);
    assert_contains_text(harness.window(), "51999.00");
    assert_contains_text(harness.window(), "52000.00");
    assert_contains_text(harness.window(), "Spread 2.00");

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("valid offset"));
    harness.set_reduce_motion(true);
    harness.run_standard_ui_gates();
    harness.resize(420.0, 340.0);
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());
    harness.resize(1280.0, 800.0);
    harness.pump_until_idle(60);
}

#[test]
fn price_multiplier_and_window_select_ui_grouping_and_config_persistence() {
    let route = cat::spot_route();
    let btc_entry = spot_entry(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_key = btc_entry.listing.key.clone();
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    let _ws_hold: Arc<Mutex<Vec<EventSender>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&_ws_hold);
        adapter.on_subscribe(move |_route, _req| {
            let (tx, handle) = subscription_channel();
            hold.lock().unwrap().push(tx);
            Ok(handle)
        });
    }
    {
        let btc_key = btc_key.clone();
        adapter.on_execute(move |_route, _req| {
            let book = NativeOrderBook {
                sequence: MarketSequence::Numeric(50),
                timestamp: Some(1_700_000_000_000),
                asks: native_levels(&[
                    ("100.01", "2.000"),
                    ("100.45", "3.000"),
                    ("101.05", "1.000"),
                ]),
                bids: native_levels(&[("99.95", "4.000"), ("99.10", "6.000"), ("98.80", "3.000")]),
            };
            Ok(ProtocolResponse::OrderBook(NativeListing::new(
                btc_key.clone(),
                book,
            )))
        });
    }

    let invalid_tab = raw_tab_spec(Some(btc_sel), r#"{"price_multiplier":7,"window_size":999}"#);
    let mut harness = WidgetTestHarness::for_tabbed_widget::<OrderBookWidget>(
        vec![invalid_tab],
        0,
        move |runtime, services, _host| {
            let connector = build_connector(runtime, adapter, vec![btc_entry]);
            services.insert(connector);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("100.01"))
    });
    harness.pump_until_idle(60);

    let normalized_doc = harness
        .spy
        .last_saved_document()
        .expect("invalid config on load should mark config_dirty");
    let normalized_cfg = extract_first_tab_config(&normalized_doc);
    assert_eq!(normalized_cfg.price_multiplier, 1);
    assert_eq!(normalized_cfg.window_size, 25);

    assert_contains_text(harness.window(), "100.01");
    assert_contains_text(harness.window(), "100.45");
    assert_contains_text(harness.window(), "99.95");
    assert_contains_text(harness.window(), "99.10");

    harness.click_a11y(accesskit::Role::ComboBox, "Order book price grouping");
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    assert_no_visible_text_overlap(harness.window());

    click_exact_option(&mut harness, "1");
    harness.pump_frames(3, 16.6);

    assert_contains_text(harness.window(), "101");
    assert_contains_text(harness.window(), "5.000");
    assert_contains_text(harness.window(), "102");
    assert_contains_text(harness.window(), "99");
    assert_contains_text(harness.window(), "10.000");
    assert_contains_text(harness.window(), "98");
    assert_contains_text(harness.window(), "99.98");
    assert_contains_text(harness.window(), "Spread 0.06");
    assert_not_contains_text(harness.window(), "100.01");
    assert_not_contains_text(harness.window(), "99.95");

    let saved_after_mult = harness
        .spy
        .last_saved_document()
        .expect("saved doc after multiplier select");
    let cfg_after_mult = extract_first_tab_config(&saved_after_mult);
    assert_eq!(cfg_after_mult.price_multiplier, 100);

    harness.click_a11y(accesskit::Role::ComboBox, "Order book visible rows");
    harness.pump_frames(2, 16.6);
    click_exact_option(&mut harness, "50 rows");
    harness.pump_frames(3, 16.6);

    let saved_after_window = harness
        .spy
        .last_saved_document()
        .expect("saved doc after window select");
    let cfg_after_window = extract_first_tab_config(&saved_after_window);
    assert_eq!(cfg_after_window.price_multiplier, 100);
    assert_eq!(cfg_after_window.window_size, 50);

    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(60);
}

#[test]
fn shallow_depth_route_adapts_window_options_and_persists() {
    let route = cat::spot_route();
    let btc_entry = spot_entry(&route, "BTC", "USDT", "BTCUSDT", "0.1", "0.01");
    let btc_key = btc_entry.listing.key.clone();
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    adapter.set_route_limits(
        route.clone(),
        AdapterLimits {
            order_book_depth_limit: 20,
            timeframes: Vec::new(),
            adjustments: Vec::new(),
        },
    );

    let _ws_hold: Arc<Mutex<Vec<EventSender>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let hold = Arc::clone(&_ws_hold);
        adapter.on_subscribe(move |_route, _req| {
            let (tx, handle) = subscription_channel();
            hold.lock().unwrap().push(tx);
            Ok(handle)
        });
    }
    {
        let btc_key = btc_key.clone();
        adapter.on_execute(move |_route, _req| {
            let mut ask_pairs = Vec::with_capacity(10);
            let mut bid_pairs = Vec::with_capacity(10);
            for i in 0..10 {
                ask_pairs.push((
                    format!("{:.1}", 200.1 + (i as f64) * 0.1),
                    "1.00".to_owned(),
                ));
                bid_pairs.push((
                    format!("{:.1}", 199.9 - (i as f64) * 0.1),
                    "1.00".to_owned(),
                ));
            }
            let ask_refs: Vec<(&str, &str)> = ask_pairs
                .iter()
                .map(|(p, q)| (p.as_str(), q.as_str()))
                .collect();
            let bid_refs: Vec<(&str, &str)> = bid_pairs
                .iter()
                .map(|(p, q)| (p.as_str(), q.as_str()))
                .collect();
            Ok(ProtocolResponse::OrderBook(NativeListing::new(
                btc_key.clone(),
                NativeOrderBook {
                    sequence: MarketSequence::Numeric(1),
                    timestamp: Some(1_700_000_000_000),
                    asks: native_levels(&ask_refs),
                    bids: native_levels(&bid_refs),
                },
            )))
        });
    }

    let tabs = vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())];
    let mut harness = WidgetTestHarness::for_tabbed_widget::<OrderBookWidget>(
        tabs,
        0,
        move |runtime, services, _host| {
            let connector = build_connector(runtime, adapter, vec![btc_entry]);
            services.insert(connector);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("200.1"))
    });
    harness.pump_until_idle(60);

    let normalized_doc = harness
        .spy
        .last_saved_document()
        .expect("shallow depth should normalize window_size and mark config_dirty");
    assert_eq!(extract_first_tab_config(&normalized_doc).window_size, 20);
    assert_contains_text(harness.window(), "20 rows");

    harness.click_a11y(accesskit::Role::ComboBox, "Order book visible rows");
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "5 rows");
    assert_contains_text(harness.window(), "10 rows");
    assert_contains_text(harness.window(), "20 rows");
    assert_not_contains_text(harness.window(), "25 rows");
    assert_not_contains_text(harness.window(), "50 rows");
    assert_not_contains_text(harness.window(), "100 rows");

    click_exact_option(&mut harness, "5 rows");
    harness.pump_frames(3, 16.6);

    let saved = harness
        .spy
        .last_saved_document()
        .expect("saved shallow window");
    assert_eq!(extract_first_tab_config(&saved).window_size, 5);
    assert_contains_text(harness.window(), "200.5");
    assert_not_contains_text(harness.window(), "200.6");
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(60);
}

#[test]
fn multi_tab_warm_cache_workspace_restore_and_follow_group_sync() {
    let route = cat::spot_route();
    let btc_entry = spot_entry(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let eth_entry = spot_entry(&route, "ETH", "USDT", "ETHUSDT", "0.01", "0.01");
    let btc_key = btc_entry.listing.key.clone();
    let eth_key = eth_entry.listing.key.clone();
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };
    let eth_sel = InstrumentSelection {
        listing: eth_key.clone(),
    };

    let block_btc = Arc::new(AtomicBool::new(false));
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    let _ws_hold: Arc<Mutex<Vec<EventSender>>> = Arc::new(Mutex::new(Vec::new()));

    {
        let hold = Arc::clone(&_ws_hold);
        adapter.on_subscribe(move |_route, _req| {
            let (tx, handle) = subscription_channel();
            hold.lock().unwrap().push(tx);
            Ok(handle)
        });
    }
    {
        let btc_key = btc_key.clone();
        let eth_key = eth_key.clone();
        let block_btc = Arc::clone(&block_btc);
        adapter.on_execute(move |_route, req| {
            let ProtocolRequest::FetchOrderBook(query) = req else {
                panic!("expected FetchOrderBook");
            };
            if query.listing == btc_key {
                if block_btc.load(Ordering::Acquire) {
                    return Err(MarketParticipantError::Configuration("gated".into()));
                }
                Ok(ProtocolResponse::OrderBook(NativeListing::new(
                    btc_key.clone(),
                    NativeOrderBook {
                        sequence: MarketSequence::Numeric(10),
                        timestamp: Some(1_700_000_000_000),
                        asks: native_levels(&[("61001.00", "2.000")]),
                        bids: native_levels(&[("60999.00", "3.000")]),
                    },
                )))
            } else if query.listing == eth_key {
                Ok(ProtocolResponse::OrderBook(NativeListing::new(
                    eth_key.clone(),
                    NativeOrderBook {
                        sequence: MarketSequence::Numeric(20),
                        timestamp: Some(1_700_000_000_000),
                        asks: native_levels(&[("3201.00", "10.00")]),
                        bids: native_levels(&[("3199.00", "12.00")]),
                    },
                )))
            } else {
                panic!("unexpected listing");
            }
        });
    }

    let btc_tab_id = TabId::generate();
    let eth_tab_id = TabId::generate();
    let initial_tabs = vec![
        InstrumentTabSpec {
            id: btc_tab_id.clone(),
            selection: Some(btc_sel.clone()),
            pinned: true,
            config: Some(VersionedWidgetConfig::encode(&OrderBookTabConfig::default()).unwrap()),
        },
        InstrumentTabSpec {
            id: eth_tab_id.clone(),
            selection: Some(eth_sel.clone()),
            pinned: true,
            config: Some(VersionedWidgetConfig::encode(&OrderBookTabConfig::default()).unwrap()),
        },
    ];

    let mut registry = WidgetRegistry::new();
    registry
        .register_tabbed::<OrderBookWidget>()
        .expect("register order_book");
    let primary_pane_id = PaneId::generate();
    let ws1_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws1_id.clone(),
            name: SmolStr::new_static("Primary"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: primary_pane_id.clone(),
                    content: PaneContentSpec::TabbedWidget {
                        widget_id: SmolStr::new_static("kytrix.order_book"),
                        tabs: initial_tabs,
                        active_tab: 0,
                    },
                    follow_group: Some(FollowGroup::GROUP_1),
                },
            },
        }],
    };

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |runtime, services, _host| {
            let connector = build_connector(runtime, adapter, vec![btc_entry, eth_entry]);
            services.insert(connector);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("61001.00"))
    });
    harness.pump_until_idle(60);

    let second_pane_id = {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut env = StageEnv::new(window, reactive, &harness.registry, &harness.host);
        let new_pane = harness
            .manager
            .split_pane(
                &primary_pane_id,
                SplitOrientation::Horizontal,
                SplitPlacement::After,
                &mut env,
            )
            .expect("split pane");
        assert!(harness.manager.set_pane_widget(
            &new_pane,
            &widget::identity::WidgetId::new_static("kytrix.order_book"),
            env.window,
            env.reactive,
            env.registry,
            env.host,
        ));
        assert!(harness.manager.stage_mut().set_pane_follow_group(
            &new_pane,
            Some(FollowGroup::GROUP_1),
            env.window,
            env.reactive,
            env.host,
        ));
        new_pane
    };
    harness.pump_frames(3, 16.6);

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().activate_tab(
            &primary_pane_id,
            &eth_tab_id,
            window,
            reactive,
            &harness.host,
        ));
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .filter(|t| t.contains("3201.00"))
            .count()
            >= 2
    });
    let follower_headers = harness
        .manager
        .stage()
        .pane_tab_headers(&second_pane_id, &harness.host)
        .expect("follower tabs");
    assert!(
        follower_headers
            .iter()
            .any(|t| t.active && t.selection.as_ref() == Some(&eth_sel))
    );

    block_btc.store(true, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().activate_tab(
            &primary_pane_id,
            &btc_tab_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "61001.00");
    assert_contains_text(harness.window(), "60999.00");

    let ws2_id = {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness
            .manager
            .add_workspace(
                "Secondary",
                window,
                reactive,
                &harness.registry,
                &harness.host,
            )
            .expect("add workspace")
    };
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "61001.00");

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
    let _ = ws2_id;
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "61001.00");
    assert_contains_text(harness.window(), "60999.00");

    block_btc.store(false, Ordering::Release);
    harness.pump_until_idle(60);
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn error_retry_empty_waiting_and_unloaded_market_recovery() {
    let route = cat::spot_route();
    let btc_entry = spot_entry(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_key: VenueListingKey = btc_entry.listing.key.clone();
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let empty_harness_tabs = vec![tab_spec(None, &OrderBookTabConfig::default())];
    let mut waiting_harness = WidgetTestHarness::for_tabbed_widget::<OrderBookWidget>(
        empty_harness_tabs,
        0,
        |_runtime, _services, _host| {},
    );
    waiting_harness.pump_frames(2, 16.6);
    assert_contains_text(waiting_harness.window(), "Select instrument");
    assert_not_contains_text(waiting_harness.window(), "<p");
    waiting_harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(waiting_harness.window(), "选择标的");
    waiting_harness.set_language(LanguageCode::En);
    assert_no_visible_text_overlap(waiting_harness.window());
    waiting_harness.pump_until_idle(30);

    let fail_first = Arc::new(AtomicBool::new(true));
    let return_empty = Arc::new(AtomicBool::new(false));
    let ws_sender: Arc<Mutex<Option<EventSender>>> = Arc::new(Mutex::new(None));
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));

    {
        let ws_sender = Arc::clone(&ws_sender);
        adapter.on_subscribe(move |_route, _req| {
            let (tx, handle) = subscription_channel();
            *ws_sender.lock().unwrap() = Some(tx);
            Ok(handle)
        });
    }
    {
        let fail_first = Arc::clone(&fail_first);
        let return_empty = Arc::clone(&return_empty);
        let btc_key = btc_key.clone();
        adapter.on_execute(move |_route, _req| {
            if fail_first.swap(false, Ordering::AcqRel) {
                return Err(MarketParticipantError::RateLimited {
                    retry_after_ms: Some(1_000),
                    remaining_quota: Some(0),
                });
            }
            if return_empty.load(Ordering::Acquire) {
                return Ok(ProtocolResponse::OrderBook(NativeListing::new(
                    btc_key.clone(),
                    NativeOrderBook {
                        sequence: MarketSequence::Numeric(1),
                        timestamp: Some(1_700_000_000_000),
                        asks: Vec::new(),
                        bids: Vec::new(),
                    },
                )));
            }
            Ok(ProtocolResponse::OrderBook(NativeListing::new(
                btc_key.clone(),
                NativeOrderBook {
                    sequence: MarketSequence::Numeric(1),
                    timestamp: Some(1_700_000_000_000),
                    asks: native_levels(&[("41001.00", "2.000")]),
                    bids: native_levels(&[("40999.00", "3.000")]),
                },
            )))
        });
    }

    let connector_holder: Arc<Mutex<Option<Arc<MarketParticipantsConnector>>>> =
        Arc::new(Mutex::new(None));
    let holder_for_setup = Arc::clone(&connector_holder);
    let mut harness = WidgetTestHarness::for_tabbed_widget::<OrderBookWidget>(
        vec![tab_spec(Some(btc_sel), &OrderBookTabConfig::default())],
        0,
        move |runtime, services, _host| {
            let connector = build_connector(runtime, adapter, Vec::new());
            *holder_for_setup.lock().unwrap() = Some(Arc::clone(&connector));
            services.insert(connector);
        },
    );

    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Market participant");
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(30);

    let connector = connector_holder.lock().unwrap().clone().expect("connector");
    connector
        .load_fixture(
            &definitions(&[VenueId::Binance]),
            &[],
            &[(route, vec![btc_entry])],
        )
        .expect("load fixture dynamically");
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    harness.pump_until_idle(30);

    return_empty.store(true, Ordering::Release);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(30);

    let tx = ws_sender
        .lock()
        .unwrap()
        .clone()
        .expect("ws sender after empty sync");
    tx.send(Ok(ProtocolEvent::OrderBook(NativeListing::new(
        btc_key.clone(),
        NativeOrderBookUpdate {
            snapshot: false,
            first_sequence: MarketSequence::Numeric(2),
            last_sequence: MarketSequence::Numeric(2),
            previous_sequence: Some(MarketSequence::Numeric(1)),
            timestamp: Some(1_700_000_001_000),
            asks: native_levels(&[("41001.00", "2.000")]),
            bids: native_levels(&[("40999.00", "3.000")]),
        },
    ))))
    .expect("send non-empty delta");

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("41001.00"))
    });
    assert_contains_text(harness.window(), "40999.00");
    harness.pump_until_idle(60);

    return_empty.store(false, Ordering::Release);
    tx.send(Err(MarketParticipantError::RateLimited {
        retry_after_ms: Some(1_000),
        remaining_quota: Some(0),
    }))
    .expect("send stream error");
    harness.pump_until(Duration::from_secs(3), |h| {
        find_node_by_a11y(h.window(), accesskit::Role::Alert, "rate").is_some()
            || h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(harness.window(), "41001.00");

    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("41001.00"))
            && !h.visible_texts().iter().any(|t| t.contains("Retry"))
    });

    let dark = harness.readback();
    harness.set_appearance(Appearance::Light);
    let light = harness.readback();
    let full = LogicalRect::new(
        px(0.0),
        px(0.0),
        px(dark.width as f32),
        px(dark.height as f32),
    );
    assert_region_changed(&dark, &light, full, 0.25);
    harness.set_appearance(Appearance::Dark);
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(60);
}
