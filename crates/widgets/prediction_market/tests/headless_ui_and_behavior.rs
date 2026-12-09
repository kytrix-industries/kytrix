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
        PaneContentSpec, PaneSpec, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceLayout,
        WorkspacesDocument,
    },
};
use app_config_provider::notification::ConfigNotification;
use i18n::language::codes::LanguageCode;
use market_participants_connector::{
    adapter::{
        request::ProtocolRequest,
        response::{ProtocolEvent, ProtocolResponse},
    },
    catalog::store::Catalog,
    connector::{MarketParticipantsConnector, MarketParticipantsConnectorInput},
    error::MarketParticipantError,
    runtime::MarketParticipantNetworkSnapshot,
    test_support::{FakeMarketAdapter, definitions, subscription_channel},
};
use market_participants_model::{
    decimal::{Fraction, Quantity, Tick},
    identifier::{CtfTokenId, IdentifierValue, VenueId, VenueScopeId},
    listing::{
        route::{VenueListingKey, VenueRoute},
        venue::{PolymarketProtocolVersion, VenueListingId},
    },
    outcome::{OutcomeGroupId, OutcomeLegRef, OutcomeMemberId, OutcomeSideId},
    prediction::{
        PredictionBookLevel, PredictionBookLevelChange, PredictionCategory, PredictionEventCard,
        PredictionEventRef, PredictionEventView, PredictionEventsPage, PredictionLeg,
        PredictionMarket, PredictionMarketGroup, PredictionMarketRef, PredictionNativeLeg,
        PredictionOptionCard, PredictionOrderBook, PredictionOrderBookUpdate, PredictionPricePoint,
        PredictionRange, PredictionSeries,
    },
};
use network::transport::hub::{TransportHub, TransportPolicy};
use prediction_market::{
    PredictionMarketConfig, PredictionMarketWidget,
    book::group_book,
    chart::{build_step_polyline, split_step_polyline},
    config::{DEFAULT_ORDER_BOOK_RATIO, MAX_ORDER_BOOK_RATIO, MIN_ORDER_BOOK_RATIO},
    model::{MAX_SERIES, PredictionMarketSnapshot},
};
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::sync::mpsc::UnboundedSender;
use ui_core::{
    event::InputKind,
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
};
use ui_kit::theme::Appearance;
use widget::{
    identity::{PaneId, WorkspaceId},
    registry::WidgetRegistry,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y,
    },
};

type EventSender = UnboundedSender<Result<ProtocolEvent, MarketParticipantError>>;

fn polymarket_route() -> VenueRoute {
    VenueRoute::new(
        VenueId::Polymarket,
        VenueScopeId::new("predict").expect("predict scope"),
    )
}

fn parse_fraction(s: &str) -> Fraction {
    s.parse().expect("valid fraction")
}

fn parse_qty(s: &str) -> Quantity {
    s.parse().expect("valid quantity")
}

fn parse_tick(s: &str) -> Tick {
    s.parse().expect("valid tick")
}

fn make_hex_identity(seed: u8) -> String {
    format!("v1/{:02x}{}", seed, "a".repeat(62))
}

fn make_leg_ref(seed: u8) -> OutcomeLegRef {
    OutcomeLegRef {
        group: OutcomeGroupId::from_identity_value(&make_hex_identity(seed)).expect("group id"),
        member: OutcomeMemberId::from_identity_value(&make_hex_identity(seed.wrapping_add(30)))
            .expect("member id"),
        side: OutcomeSideId::from_identity_value(&make_hex_identity(seed.wrapping_add(60)))
            .expect("side id"),
    }
}

fn make_listing_key(seed: u8) -> VenueListingKey {
    let val = format!(
        "listing-id/v1/{:02x}{}",
        seed.wrapping_add(90),
        "a".repeat(62)
    );
    VenueListingKey {
        route: polymarket_route(),
        listing_id: VenueListingId::from_identity_value(&val).expect("listing id"),
    }
}

fn make_leg(seed: u8, label: &str, prob: &str) -> PredictionLeg {
    PredictionLeg {
        leg: make_leg_ref(seed),
        label: SmolStr::new(label),
        probability: Some(parse_fraction(prob)),
        listing: make_listing_key(seed),
        native: PredictionNativeLeg::Polymarket {
            protocol: PolymarketProtocolVersion::V1,
            asset_id: CtfTokenId::new(format!("{}", 10_000 + u32::from(seed)))
                .expect("valid token id"),
        },
    }
}

fn make_event_ref(id: &str) -> PredictionEventRef {
    PredictionEventRef {
        route: polymarket_route(),
        native_event: IdentifierValue::new(id).expect("event id"),
    }
}

fn make_market_ref(event: &PredictionEventRef, id: &str) -> PredictionMarketRef {
    PredictionMarketRef {
        event: event.clone(),
        native_market: IdentifierValue::new(id).expect("market id"),
    }
}

fn make_fed_event_view() -> PredictionEventView {
    let event = make_event_ref("evt-fed-2026");
    let m_mar = make_market_ref(&event, "mkt-mar");
    let m_jun = make_market_ref(&event, "mkt-jun");
    let m_dec = make_market_ref(&event, "mkt-dec");

    let mar_yes = make_leg(1, "Yes", "0.62");
    let mar_no = make_leg(2, "No", "0.38");
    let jun_yes = make_leg(3, "Cut 25bp", "0.48");
    let jun_no = make_leg(4, "Hold", "0.52");
    let dec_yes = make_leg(5, "Hike", "0.18");
    let dec_no = make_leg(6, "No Hike", "0.82");

    PredictionEventView {
        event,
        title: SmolStr::new_static("Fed Rate Decision"),
        category: PredictionCategory::new("macro", "Macro"),
        ends_at: Some(1_790_000_000_000),
        markets: vec![
            PredictionMarket {
                market: m_mar,
                question: SmolStr::new_static("Fed cuts in March 2026?"),
                label: SmolStr::new_static("Mar 2026"),
                group: PredictionMarketGroup::new("cut", "Rate Cut"),
                headline: true,
                open: true,
                default_leg: Some(mar_yes.leg.clone()),
                legs: vec![mar_yes, mar_no],
            },
            PredictionMarket {
                market: m_jun,
                question: SmolStr::new_static("Fed cuts in June 2026?"),
                label: SmolStr::new_static("Jun 2026"),
                group: PredictionMarketGroup::new("cut", "Rate Cut"),
                headline: false,
                open: true,
                default_leg: Some(jun_yes.leg.clone()),
                legs: vec![jun_yes, jun_no],
            },
            PredictionMarket {
                market: m_dec,
                question: SmolStr::new_static("Fed hikes in Dec 2026?"),
                label: SmolStr::new_static("Dec 2026"),
                group: PredictionMarketGroup::new("hike", "Rate Hike"),
                headline: false,
                open: true,
                default_leg: Some(dec_yes.leg.clone()),
                legs: vec![dec_yes, dec_no],
            },
        ],
    }
}

fn make_event_cards() -> Vec<PredictionEventCard> {
    let fed_event = make_event_ref("evt-fed-2026");
    let fed_mkt = make_market_ref(&fed_event, "mkt-mar");
    let btc_event = make_event_ref("evt-btc-150k");
    let btc_mkt = make_market_ref(&btc_event, "mkt-btc");
    vec![
        PredictionEventCard {
            event: fed_event,
            title: SmolStr::new_static("Fed Rate Decision"),
            category: PredictionCategory::new("macro", "Macro"),
            ends_at: Some(1_790_000_000_000),
            volume: Some(parse_qty("1500000")),
            liquidity: Some(parse_qty("420000")),
            options: vec![
                PredictionOptionCard {
                    market: fed_mkt.clone(),
                    leg: make_leg_ref(1),
                    label: SmolStr::new_static("Yes"),
                    probability: Some(parse_fraction("0.62")),
                },
                PredictionOptionCard {
                    market: fed_mkt,
                    leg: make_leg_ref(2),
                    label: SmolStr::new_static("No"),
                    probability: Some(parse_fraction("0.38")),
                },
            ],
            remaining_options: 0,
            market_count: 3,
            remaining_markets: 2,
        },
        PredictionEventCard {
            event: btc_event,
            title: SmolStr::new_static("Bitcoin above 150k"),
            category: PredictionCategory::new("crypto", "Crypto"),
            ends_at: Some(1_790_000_000_000),
            volume: Some(parse_qty("980000")),
            liquidity: Some(parse_qty("310000")),
            options: vec![PredictionOptionCard {
                market: btc_mkt,
                leg: make_leg_ref(10),
                label: SmolStr::new_static("Yes"),
                probability: Some(parse_fraction("0.41")),
            }],
            remaining_options: 0,
            market_count: 1,
            remaining_markets: 0,
        },
    ]
}

fn make_series_for_legs(legs: &[PredictionLeg]) -> Vec<PredictionSeries> {
    let base_ts: i64 = 1_770_000_000_000;
    legs.iter()
        .enumerate()
        .map(|(idx, leg)| {
            let start = if idx % 2 == 0 { 0.55 } else { 0.45 };
            let points = (0..8)
                .map(|step| {
                    let delta = (step as f64) * 0.015 * if idx % 2 == 0 { 1.0 } else { -1.0 };
                    let p = (start + delta).clamp(0.05, 0.95);
                    PredictionPricePoint {
                        timestamp: base_ts + step * 300_000,
                        probability: parse_fraction(&format!("{p:.2}")),
                    }
                })
                .collect();
            PredictionSeries {
                leg: leg.leg.clone(),
                points,
            }
        })
        .collect()
}

fn make_sample_order_book(leg: OutcomeLegRef) -> PredictionOrderBook {
    PredictionOrderBook {
        leg,
        tick_size: parse_tick("0.01"),
        asks: vec![
            PredictionBookLevel {
                price: parse_fraction("0.63"),
                size: parse_qty("120"),
            },
            PredictionBookLevel {
                price: parse_fraction("0.64"),
                size: parse_qty("240"),
            },
            PredictionBookLevel {
                price: parse_fraction("0.68"),
                size: parse_qty("310"),
            },
            PredictionBookLevel {
                price: parse_fraction("0.72"),
                size: parse_qty("180"),
            },
        ],
        bids: vec![
            PredictionBookLevel {
                price: parse_fraction("0.61"),
                size: parse_qty("150"),
            },
            PredictionBookLevel {
                price: parse_fraction("0.60"),
                size: parse_qty("280"),
            },
            PredictionBookLevel {
                price: parse_fraction("0.55"),
                size: parse_qty("220"),
            },
            PredictionBookLevel {
                price: parse_fraction("0.51"),
                size: parse_qty("400"),
            },
        ],
        last_trade_price: Some(parse_fraction("0.62")),
        timestamp: 1_770_000_000_000,
    }
}

fn build_connector(
    runtime: &tokio::runtime::Handle,
    adapter: Arc<FakeMarketAdapter>,
    load_polymarket: bool,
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
    if load_polymarket {
        connector
            .load_fixture(&definitions(&[VenueId::Polymarket]), &[], &[])
            .expect("load polymarket fixture");
    }
    Arc::new(connector)
}

fn extract_saved_config(doc: &WorkspacesDocument) -> PredictionMarketConfig {
    let entry = doc.entries.first().expect("workspace entry");
    let WorkspaceLayout::Pane { pane } = &entry.layout else {
        panic!("expected single pane");
    };
    let PaneContentSpec::Widget { config, .. } = &pane.content else {
        panic!("expected plain widget");
    };
    config
        .clone()
        .expect("saved config")
        .decode::<PredictionMarketConfig>()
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
fn config_validation_clamping_book_grouping_and_step_split_pure() {
    assert_eq!(
        PredictionMarketConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );

    let event = make_event_ref("evt-1");
    let other_event = make_event_ref("evt-2");
    let mut cfg = PredictionMarketConfig {
        event: Some(event.clone()),
        event_title: Some(SmolStr::new_static("Event One")),
        market: Some(make_market_ref(&other_event, "mkt-bad")),
        range: PredictionRange::Hour6,
        order_book_visible: true,
        order_book_ratio: 0.05,
        order_book_grouping: 7,
    };
    assert!(cfg.normalize());
    assert!((cfg.order_book_ratio - MIN_ORDER_BOOK_RATIO).abs() < 1e-6);
    assert_eq!(cfg.order_book_grouping, 1);
    assert!(cfg.market.is_none());

    cfg.order_book_ratio = 0.98;
    assert!(cfg.normalize());
    assert!((cfg.order_book_ratio - MAX_ORDER_BOOK_RATIO).abs() < 1e-6);

    cfg.order_book_ratio = f32::NAN;
    assert!(cfg.normalize());
    assert!((cfg.order_book_ratio - DEFAULT_ORDER_BOOK_RATIO).abs() < 1e-6);

    cfg.order_book_grouping = 100;
    assert!(!cfg.normalize());

    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode config");
    let decoded = encoded.decode::<PredictionMarketConfig>();
    assert_eq!(decoded, cfg);

    let book = make_sample_order_book(make_leg_ref(1));
    let g1 = group_book(&book, 1);
    assert!(!g1.is_empty);
    assert_eq!(g1.asks.len(), 4);
    assert_eq!(g1.bids.len(), 4);
    assert_eq!(g1.spread_text.as_deref(), Some("2¢"));

    let g10 = group_book(&book, 10);
    assert_eq!(g10.asks.len(), 2);
    assert_eq!(g10.bids.len(), 2);
    assert_eq!(g10.asks[0].price_text.as_str(), "70¢");
    assert_eq!(g10.bids[0].price_text.as_str(), "60¢");

    let mut legs = Vec::with_capacity(14);
    let mut series = Vec::with_capacity(14);
    for i in 0..14_u8 {
        let leg = make_leg(i + 1, &format!("Candidate {i}"), "0.10");
        series.push(PredictionSeries {
            leg: leg.leg.clone(),
            points: vec![PredictionPricePoint {
                timestamp: 1_770_000_000_000,
                probability: parse_fraction("0.10"),
            }],
        });
        legs.push(leg);
    }
    let market = PredictionMarket {
        market: make_market_ref(&event, "mkt-14"),
        question: SmolStr::new_static("14-way market"),
        label: SmolStr::new_static("Primary"),
        group: PredictionMarketGroup::new("main", "Main"),
        headline: true,
        open: true,
        default_leg: Some(legs[0].leg.clone()),
        legs,
    };
    let event_view = PredictionEventView {
        event: event.clone(),
        title: SmolStr::new_static("14-way"),
        category: PredictionCategory::new("all", "All"),
        ends_at: None,
        markets: vec![market.clone()],
    };
    let snap =
        PredictionMarketSnapshot::from_loaded(1, PredictionRange::All, event_view, market, series);
    assert_eq!(snap.series.len(), MAX_SERIES);
    assert_eq!(snap.omitted, 2);

    let screen = vec![
        LogicalPoint::new(px(0.0), px(50.0)),
        LogicalPoint::new(px(100.0), px(20.0)),
        LogicalPoint::new(px(200.0), px(80.0)),
    ];
    let step = build_step_polyline(&screen);
    assert_eq!(step.len(), 5);
    let (past, future) = split_step_polyline(&step, 50.0);
    assert_eq!(past.first(), Some(&LogicalPoint::new(px(0.0), px(50.0))));
    assert_eq!(past.last(), Some(&LogicalPoint::new(px(50.0), px(50.0))));
    assert_eq!(future.first(), Some(&LogicalPoint::new(px(50.0), px(50.0))));
    assert_eq!(future.last(), Some(&LogicalPoint::new(px(200.0), px(80.0))));
}

#[test]
fn waiting_to_loaded_dialog_search_select_live_updates_and_a11y() {
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Polymarket));
    let seen_searches: Arc<Mutex<Vec<Option<SmolStr>>>> = Arc::new(Mutex::new(Vec::new()));
    let series_tx: Arc<Mutex<Option<EventSender>>> = Arc::new(Mutex::new(None));
    let book_tx: Arc<Mutex<Option<EventSender>>> = Arc::new(Mutex::new(None));
    let event_view = make_fed_event_view();

    {
        let seen_searches = Arc::clone(&seen_searches);
        let event_view = event_view.clone();
        adapter.on_execute(move |_route, req| match req {
            ProtocolRequest::FetchPredictionEvents(q) => {
                seen_searches.lock().unwrap().push(q.search.clone());
                let mut cards = make_event_cards();
                if let Some(needle) = q.search.as_deref() {
                    let needle = needle.to_ascii_lowercase();
                    cards.retain(|c| c.title.to_ascii_lowercase().contains(&needle));
                }
                let total = cards.len() as u32;
                Ok(ProtocolResponse::PredictionEvents(PredictionEventsPage {
                    events: cards,
                    categories: vec![
                        PredictionCategory::new("macro", "Macro"),
                        PredictionCategory::new("crypto", "Crypto"),
                    ],
                    next_cursor: None,
                    total: Some(total),
                }))
            }
            ProtocolRequest::FetchPredictionEvent(_) => {
                Ok(ProtocolResponse::PredictionEvent(event_view.clone()))
            }
            ProtocolRequest::FetchPredictionSeries(q) => Ok(ProtocolResponse::PredictionSeries(
                make_series_for_legs(&q.legs),
            )),
            ProtocolRequest::FetchPredictionOrderBook(q) => Ok(
                ProtocolResponse::PredictionOrderBook(make_sample_order_book(q.leg)),
            ),
            other => panic!("unexpected execute request: {other:?}"),
        });
    }
    {
        let series_tx = Arc::clone(&series_tx);
        let book_tx = Arc::clone(&book_tx);
        adapter.on_subscribe(move |_route, req| {
            let (tx, handle) = subscription_channel();
            match req {
                ProtocolRequest::SubscribePredictionSeries(_) => {
                    *series_tx.lock().unwrap() = Some(tx);
                }
                ProtocolRequest::SubscribePredictionOrderBook(_) => {
                    *book_tx.lock().unwrap() = Some(tx);
                }
                other => panic!("unexpected subscribe request: {other:?}"),
            }
            Ok(handle)
        });
    }

    let connector_slot: Arc<Mutex<Option<Arc<MarketParticipantsConnector>>>> =
        Arc::new(Mutex::new(None));
    let conn_capture = Arc::clone(&connector_slot);
    let adapter_for_setup = Arc::clone(&adapter);

    let mut harness = WidgetTestHarness::for_widget::<PredictionMarketWidget>(
        PredictionMarketConfig::default(),
        move |rt, services, _host| {
            let connector = build_connector(rt, adapter_for_setup, false);
            *conn_capture.lock().unwrap() = Some(Arc::clone(&connector));
            services.insert(connector);
        },
    );

    assert_contains_text(harness.window(), "Market participant");
    let idle = harness.pump_until_idle(30);
    assert!(idle.idle);

    let connector = connector_slot
        .lock()
        .unwrap()
        .clone()
        .expect("connector initialized");
    connector
        .load_fixture(&definitions(&[VenueId::Polymarket]), &[], &[])
        .expect("load polymarket fixture");
    harness.bump_catalog();

    assert_contains_text(harness.window(), "Select a prediction event");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Select prediction event",
    );

    harness.click_a11y(accesskit::Role::Button, "Select prediction event");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Bitcoin above 150k"))
    });
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Dialog,
        "Select prediction event",
    );
    assert_contains_text(harness.window(), "Fed Rate Decision");
    assert_contains_text(harness.window(), "Bitcoin above 150k");

    harness.click_a11y(accesskit::Role::TextInput, "Search prediction events");
    harness.type_text("fed");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("Fed Rate Decision"))
            && !texts.iter().any(|t| t.contains("Bitcoin above 150k"))
    });
    assert!(
        seen_searches
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.as_deref() == Some("fed"))
    );

    harness.click_a11y(accesskit::Role::ListItem, "Fed Rate Decision");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("Yes"))
            && texts.iter().any(|t| t.contains("63¢"))
            && texts.iter().any(|t| t.contains("61¢"))
    });

    assert_no_visible_text_overlap(harness.window());
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Figure,
        "Prediction Market",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Splitter,
        "Resize the order book",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::ColumnHeader, "PRICE");
    assert_has_a11y_role(harness.window(), accesskit::Role::ColumnHeader, "SHARES");
    assert_has_a11y_role(harness.window(), accesskit::Role::ColumnHeader, "TOTAL");
    assert_has_a11y_role(harness.window(), accesskit::Role::List, "Asks");
    assert_has_a11y_role(harness.window(), accesskit::Role::List, "Bids");
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Spread");

    let fig = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Figure,
        "Prediction Market",
    )
    .expect("figure node");
    let pane = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_non_zero_area(harness.window(), fig.id);
    assert_contained_within(harness.window(), fig.id, pane, 2.0);

    let img = harness.readback();
    assert_not_blank(&img);
    assert_region_non_uniform(
        &img,
        LogicalRect::new(px(fig.x), px(fig.y), px(fig.width), px(fig.height)),
    );
    let book_region = find_node_by_a11y(harness.window(), accesskit::Role::Region, "Order book")
        .expect("order book region");
    assert_region_non_uniform(
        &img,
        LogicalRect::new(
            px(book_region.x),
            px(book_region.y),
            px(book_region.width),
            px(book_region.height),
        ),
    );

    let live_series = vec![PredictionSeries {
        leg: make_leg_ref(1),
        points: vec![PredictionPricePoint {
            timestamp: 1_770_005_000_000,
            probability: parse_fraction("0.79"),
        }],
    }];
    series_tx
        .lock()
        .unwrap()
        .as_ref()
        .expect("series tx")
        .send(Ok(ProtocolEvent::PredictionSeries(live_series)))
        .expect("send live series");

    let live_book = vec![PredictionOrderBookUpdate::Levels {
        bids: vec![PredictionBookLevelChange {
            price: parse_fraction("0.62"),
            size: parse_qty("999"),
        }],
        asks: vec![],
        timestamp: 1_770_005_000_000,
    }];
    book_tx
        .lock()
        .unwrap()
        .as_ref()
        .expect("book tx")
        .send(Ok(ProtocolEvent::PredictionOrderBookUpdate(live_book)))
        .expect("send live book");

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("Yes 79%")) && texts.iter().any(|t| t.contains("999.00"))
    });
    assert_no_visible_text_overlap(harness.window());
    let settled = harness.pump_until_idle(60);
    assert!(settled.idle);
}

#[test]
fn interactive_range_market_group_grouping_toggle_and_splitter_drag() {
    let event_view = make_fed_event_view();
    let seen_ranges: Arc<Mutex<Vec<PredictionRange>>> = Arc::new(Mutex::new(Vec::new()));
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Polymarket));

    {
        let seen_ranges = Arc::clone(&seen_ranges);
        let event_view = event_view.clone();
        adapter.on_execute(move |_route, req| match req {
            ProtocolRequest::FetchPredictionEvent(_) => {
                Ok(ProtocolResponse::PredictionEvent(event_view.clone()))
            }
            ProtocolRequest::FetchPredictionSeries(q) => {
                seen_ranges.lock().unwrap().push(q.range);
                Ok(ProtocolResponse::PredictionSeries(make_series_for_legs(
                    &q.legs,
                )))
            }
            ProtocolRequest::FetchPredictionOrderBook(q) => Ok(
                ProtocolResponse::PredictionOrderBook(make_sample_order_book(q.leg)),
            ),
            other => panic!("unexpected execute: {other:?}"),
        });
    }
    adapter.on_subscribe(move |_route, _req| {
        let (_tx, handle) = subscription_channel();
        Ok(handle)
    });

    let cfg = PredictionMarketConfig {
        event: Some(event_view.event.clone()),
        event_title: Some(event_view.title.clone()),
        market: None,
        range: PredictionRange::All,
        order_book_visible: true,
        order_book_ratio: 0.5,
        order_book_grouping: 1,
    };

    let mut harness =
        WidgetTestHarness::for_widget::<PredictionMarketWidget>(cfg, move |rt, services, _host| {
            services.insert(build_connector(rt, adapter, true));
        });

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("63¢"))
    });

    harness.click_a11y(accesskit::Role::ComboBox, "Prediction market timeframe");
    click_exact_option(&mut harness, "1H");
    harness.pump_until(Duration::from_secs(3), |_h| {
        seen_ranges
            .lock()
            .unwrap()
            .contains(&PredictionRange::Hour1)
    });
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("63¢"))
    });
    let saved = extract_saved_config(harness.spy.saved_documents().last().expect("saved doc"));
    assert_eq!(saved.range, PredictionRange::Hour1);

    harness.click_a11y(accesskit::Role::ComboBox, "Prediction market timeframe");
    click_exact_option(&mut harness, "ALL");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.spy
            .saved_documents()
            .last()
            .is_some_and(|d| extract_saved_config(d).range == PredictionRange::All)
    });
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("63¢"))
    });

    harness.click_a11y(accesskit::Role::ComboBox, "Select market:");
    click_exact_option(&mut harness, "Jun 2026");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Cut 25bp"))
    });

    harness.click_a11y(accesskit::Role::ComboBox, "Select market category");
    click_exact_option(&mut harness, "Rate Hike");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("Dec 2026"))
            && texts.iter().any(|t| t.contains("Hike"))
            && texts.iter().any(|t| t.contains("63¢"))
    });

    harness.click_a11y(accesskit::Role::ComboBox, "Price grouping");
    click_exact_option(&mut harness, "0.1");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("70¢"))
    });
    let saved_group =
        extract_saved_config(harness.spy.saved_documents().last().expect("saved doc"));
    assert_eq!(saved_group.order_book_grouping, 10);

    let before_drag_img = harness.readback();
    let splitter = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Splitter,
        "Resize the order book",
    )
    .expect("splitter node");
    let sx = splitter.x + splitter.width * 0.5;
    let sy = splitter.y + splitter.height * 0.5;
    harness.drag((sx, sy), (sx, sy - 130.0), 8);
    let after_drag_img = harness.readback();
    let full = LogicalRect::new(
        px(0.0),
        px(0.0),
        px(before_drag_img.width as f32),
        px(before_drag_img.height as f32),
    );
    assert_region_changed(&before_drag_img, &after_drag_img, full, 0.01);

    let saved_drag = extract_saved_config(harness.spy.saved_documents().last().expect("saved doc"));
    assert!(saved_drag.order_book_ratio > 0.55);
    assert!(saved_drag.order_book_ratio <= MAX_ORDER_BOOK_RATIO);

    let before_toggle_img = harness.readback();
    harness.click_a11y(accesskit::Role::Button, "Order book");
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), "SHARES");
    let after_hide_img = harness.readback();
    assert_region_changed(&before_toggle_img, &after_hide_img, full, 0.02);
    let saved_hidden =
        extract_saved_config(harness.spy.saved_documents().last().expect("saved doc"));
    assert!(!saved_hidden.order_book_visible);

    harness.click_a11y(accesskit::Role::Button, "Order book");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("SHARES"))
    });
    assert_no_visible_text_overlap(harness.window());
    let settled = harness.pump_until_idle(60);
    assert!(settled.idle);
}

#[test]
fn chart_pointer_hover_dim_future_tooltip_leave_and_timezone() {
    let event_view = make_fed_event_view();
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Polymarket));

    {
        let event_view = event_view.clone();
        adapter.on_execute(move |_route, req| match req {
            ProtocolRequest::FetchPredictionEvent(_) => {
                Ok(ProtocolResponse::PredictionEvent(event_view.clone()))
            }
            ProtocolRequest::FetchPredictionSeries(q) => Ok(ProtocolResponse::PredictionSeries(
                make_series_for_legs(&q.legs),
            )),
            ProtocolRequest::FetchPredictionOrderBook(q) => Ok(
                ProtocolResponse::PredictionOrderBook(make_sample_order_book(q.leg)),
            ),
            other => panic!("unexpected execute: {other:?}"),
        });
    }
    adapter.on_subscribe(move |_route, _req| {
        let (_tx, handle) = subscription_channel();
        Ok(handle)
    });

    let cfg = PredictionMarketConfig {
        event: Some(event_view.event.clone()),
        event_title: Some(event_view.title.clone()),
        market: None,
        range: PredictionRange::All,
        order_book_visible: false,
        order_book_ratio: 0.5,
        order_book_grouping: 1,
    };

    let mut harness =
        WidgetTestHarness::for_widget::<PredictionMarketWidget>(cfg, move |rt, services, _host| {
            services.insert(build_connector(rt, adapter, true));
        });
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Yes"))
    });
    let _ = harness.pump_until_idle(40);

    let fig = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Figure,
        "Prediction Market",
    )
    .expect("figure node");
    let chart_rect = LogicalRect::new(px(fig.x), px(fig.y), px(fig.width), px(fig.height));
    let unhovered_img = harness.readback();
    assert_region_non_uniform(&unhovered_img, chart_rect);

    let hover_x = fig.x + fig.width * 0.45;
    let hover_y = fig.y + fig.height * 0.5;
    harness.hover(hover_x, hover_y);
    harness.pump_frames(2, 16.6);

    let hovered_texts_utc = harness.visible_texts();
    assert!(
        hovered_texts_utc
            .iter()
            .any(|t| t.contains(".0%") || t.contains(".5%")),
        "expected tooltip probability value, got {hovered_texts_utc:?}"
    );
    let utc_time_label = hovered_texts_utc
        .iter()
        .find(|t| t.contains(',') && (t.contains("AM") || t.contains("PM")))
        .cloned()
        .expect("hover tooltip should show formatted UTC timestamp");
    assert_no_visible_text_overlap(harness.window());

    let hovered_img = harness.readback();
    assert_region_changed(&unhovered_img, &hovered_img, chart_rect, 0.005);

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("+08:00"));
    harness.pump_frames(2, 16.6);
    let hovered_texts_plus8 = harness.visible_texts();
    let plus8_time_label = hovered_texts_plus8
        .iter()
        .find(|t| t.contains(',') && (t.contains("AM") || t.contains("PM")))
        .cloned()
        .expect("hover tooltip should show formatted +08:00 timestamp");
    assert_ne!(
        utc_time_label, plus8_time_label,
        "DataTimeZone switch must update displayed timestamp"
    );

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frames(2, 16.6);
    assert!(
        !harness
            .visible_texts()
            .iter()
            .any(|t| t.contains(".0%") || t.contains(".5%"))
    );
    let cleared_img = harness.readback();
    assert_region_changed(&hovered_img, &cleared_img, chart_rect, 0.005);

    let settled = harness.pump_until_idle(40);
    assert!(settled.idle);
}

#[test]
fn fault_tolerant_order_book_404_and_chart_error_retry_recovery() {
    let event_view = make_fed_event_view();
    let event_attempts = Arc::new(AtomicUsize::new(0));
    let book_mode = Arc::new(AtomicUsize::new(0));
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Polymarket));

    {
        let event_view = event_view.clone();
        let event_attempts = Arc::clone(&event_attempts);
        let book_mode = Arc::clone(&book_mode);
        adapter.on_execute(move |_route, req| match req {
            ProtocolRequest::FetchPredictionEvent(_) => {
                let attempt = event_attempts.fetch_add(1, Ordering::AcqRel) + 1;
                if attempt == 1 {
                    return Err(MarketParticipantError::Rejected {
                        code: SmolStr::new_static("503"),
                        message: SmolStr::new_static("upstream unavailable"),
                        retryable: true,
                        raw_response: None,
                    });
                }
                Ok(ProtocolResponse::PredictionEvent(event_view.clone()))
            }
            ProtocolRequest::FetchPredictionSeries(q) => Ok(ProtocolResponse::PredictionSeries(
                make_series_for_legs(&q.legs),
            )),
            ProtocolRequest::FetchPredictionOrderBook(q) => match book_mode.load(Ordering::Acquire)
            {
                0 => Err(MarketParticipantError::Rejected {
                    code: SmolStr::new_static("404"),
                    message: SmolStr::new_static("No orderbook exists for the requested token id"),
                    retryable: false,
                    raw_response: None,
                }),
                1 => Err(MarketParticipantError::Rejected {
                    code: SmolStr::new_static("500"),
                    message: SmolStr::new_static("book backend down"),
                    retryable: true,
                    raw_response: None,
                }),
                _ => Ok(ProtocolResponse::PredictionOrderBook(
                    make_sample_order_book(q.leg),
                )),
            },
            other => panic!("unexpected execute: {other:?}"),
        });
    }
    adapter.on_subscribe(move |_route, _req| {
        let (_tx, handle) = subscription_channel();
        Ok(handle)
    });

    let cfg = PredictionMarketConfig {
        event: Some(event_view.event.clone()),
        event_title: Some(event_view.title.clone()),
        market: None,
        range: PredictionRange::All,
        order_book_visible: true,
        order_book_ratio: 0.5,
        order_book_grouping: 1,
    };

    let mut harness =
        WidgetTestHarness::for_widget::<PredictionMarketWidget>(cfg, move |rt, services, _host| {
            services.insert(build_connector(rt, adapter, true));
        });

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(harness.window(), "upstream unavailable");

    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("Yes")) && texts.iter().any(|t| t.contains("No data"))
    });

    assert_not_contains_text(harness.window(), "No orderbook exists");
    let fig = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Figure,
        "Prediction Market",
    )
    .expect("figure node");
    let img = harness.readback();
    assert_region_non_uniform(
        &img,
        LogicalRect::new(px(fig.x), px(fig.y), px(fig.width), px(fig.height)),
    );
    assert_no_visible_text_overlap(harness.window());
    let settled = harness.pump_until_idle(40);
    assert!(settled.idle);

    book_mode.store(1, Ordering::Release);
    harness.click_a11y(accesskit::Role::Button, "Order book");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::Button, "Order book");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("book backend down"))
    });
    assert_contains_text(harness.window(), "Yes");

    book_mode.store(2, Ordering::Release);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("63¢"))
    });
    assert_no_visible_text_overlap(harness.window());
    let settled2 = harness.pump_until_idle(40);
    assert!(settled2.idle);
}

#[test]
fn standard_ui_gates_warm_cache_restore_and_idle() {
    let event_view = make_fed_event_view();
    let fail_fetches = Arc::new(AtomicBool::new(false));
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Polymarket));

    {
        let event_view = event_view.clone();
        let fail_fetches = Arc::clone(&fail_fetches);
        adapter.on_execute(move |_route, req| {
            if fail_fetches.load(Ordering::Acquire) {
                return Err(MarketParticipantError::Rejected {
                    code: SmolStr::new_static("503"),
                    message: SmolStr::new_static("temporarily blocked"),
                    retryable: true,
                    raw_response: None,
                });
            }
            match req {
                ProtocolRequest::FetchPredictionEvent(_) => {
                    Ok(ProtocolResponse::PredictionEvent(event_view.clone()))
                }
                ProtocolRequest::FetchPredictionSeries(q) => Ok(
                    ProtocolResponse::PredictionSeries(make_series_for_legs(&q.legs)),
                ),
                ProtocolRequest::FetchPredictionOrderBook(q) => Ok(
                    ProtocolResponse::PredictionOrderBook(make_sample_order_book(q.leg)),
                ),
                other => panic!("unexpected execute: {other:?}"),
            }
        });
    }
    adapter.on_subscribe(move |_route, _req| {
        let (_tx, handle) = subscription_channel();
        Ok(handle)
    });

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PredictionMarketWidget>()
        .expect("register widget");

    let cfg_a = PredictionMarketConfig {
        event: Some(event_view.event.clone()),
        event_title: Some(event_view.title.clone()),
        market: None,
        range: PredictionRange::All,
        order_book_visible: true,
        order_book_ratio: 0.5,
        order_book_grouping: 1,
    };
    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("WS A"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: PaneId::generate(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.prediction_market"),
                            config: Some(
                                VersionedWidgetConfig::encode(&cfg_a).expect("encode cfg_a"),
                            ),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws_b.clone(),
                name: SmolStr::new_static("WS B"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: PaneId::generate(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.prediction_market"),
                            config: Some(
                                VersionedWidgetConfig::encode(&PredictionMarketConfig::default())
                                    .expect("encode default"),
                            ),
                        },
                        follow_group: None,
                    },
                },
            },
        ],
    };

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, _host| {
            services.insert(build_connector(rt, adapter, true));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("Yes")) && texts.iter().any(|t| t.contains("63¢"))
    });

    harness.run_standard_ui_gates();
    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "预测市场");
    assert_contains_text(harness.window(), "订单簿");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(LanguageCode::En);

    harness.set_appearance(Appearance::Light);
    let light_img = harness.readback();
    assert_not_blank(&light_img);
    harness.set_appearance(Appearance::Dark);
    let dark_img = harness.readback();
    assert_region_changed(
        &dark_img,
        &light_img,
        LogicalRect::new(
            px(0.0),
            px(0.0),
            px(dark_img.width as f32),
            px(dark_img.height as f32),
        ),
        0.2,
    );

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.switch_workspace(
            &ws_b,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "Select a prediction event");
    assert_not_contains_text(harness.window(), "63¢");

    fail_fetches.store(true, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.switch_workspace(
            &ws_a,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);

    assert_contains_text(harness.window(), "Fed Rate Decision");
    assert_contains_text(harness.window(), "Yes");
    assert_contains_text(harness.window(), "63¢");
    let restored_img = harness.readback();
    assert_not_blank(&restored_img);

    fail_fetches.store(false, Ordering::Release);
    let settled = harness.pump_until_idle(60);
    assert!(settled.idle);
}
