use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::{DataStream, PushOutcome},
    time::UnixMillis,
};
use i18n::locale::Locale;
use market_model::{
    error::MarketError,
    instrument::ListingKey,
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookLevel, OrderBookSnapshot, OrderBookUpdate, StatsQuery,
        TakerVolumePoint, Ticker, TimeFrame,
    },
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource},
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventDetail, PredictionEventRef,
        PredictionEventsPage, PredictionEventsQuery, PredictionLeg, PredictionLegRef,
        PredictionMarket, PredictionMarketRef, PredictionOptionSummary, PredictionOrderBook,
        PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange, PredictionSeries,
    },
    venue::{POLYMARKET_PREDICT, ScopeDescriptor, VenueId, VenueRoute, venue_descriptor},
};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    event::InputKind,
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
};
use widget::{
    contract::Widget,
    descriptor::{InstrumentRole, WidgetCategory},
    headless::{
        assertions::{
            assert_contained_within, assert_contains_text, assert_has_a11y_role,
            assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
            assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
            find_node_by_a11y,
        },
        harness::WidgetHarness,
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WidgetConfig, WidgetConfigSchemaVersion, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument, decode_or_default,
    },
    registry::WidgetRegistry,
};
use widget_prediction_market::{
    book::group_book,
    chart::{build_step_polyline, split_step_polyline},
    config::{
        DEFAULT_ORDER_BOOK_GROUPING, DEFAULT_ORDER_BOOK_RATIO, GROUPING_MULTIPLIERS,
        MAX_ORDER_BOOK_RATIO, MIN_ORDER_BOOK_RATIO, PredictionMarketConfig, clamp_order_book_ratio,
    },
    model::{MAX_SERIES, PredictionMarketError, PredictionMarketSnapshot},
    widget::PredictionMarketWidget,
};

fn polymarket_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT)
}

fn polymarket_scope() -> ScopeDescriptor {
    let caps = venue_descriptor(VenueId::Polymarket)
        .scopes
        .iter()
        .find(|s| s.scope == POLYMARKET_PREDICT)
        .expect("polymarket scope")
        .capabilities;
    ScopeDescriptor {
        route: polymarket_route(),
        capabilities: caps,
        has_catalog: false,
    }
}

fn parse_dec(s: &str) -> Decimal {
    parse_decimal(s).expect("valid decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid timestamp")
}

fn make_event_ref(id: &str) -> PredictionEventRef {
    PredictionEventRef {
        route: polymarket_route(),
        event_id: SmolStr::new(id),
    }
}

fn make_market_ref(event: &PredictionEventRef, id: &str) -> PredictionMarketRef {
    PredictionMarketRef {
        event: event.clone(),
        market_id: SmolStr::new(id),
    }
}

fn make_leg_ref(market: &PredictionMarketRef, id: &str) -> PredictionLegRef {
    PredictionLegRef {
        market: market.clone(),
        leg_id: SmolStr::new(id),
    }
}

fn make_leg(market: &PredictionMarketRef, id: &str, label: &str) -> PredictionLeg {
    PredictionLeg {
        leg: make_leg_ref(market, id),
        label: SmolStr::new(label),
    }
}

fn make_fed_event_detail() -> PredictionEventDetail {
    let event = make_event_ref("evt-fed-2026");
    let m_mar = make_market_ref(&event, "mkt-mar");
    let m_jun = make_market_ref(&event, "mkt-jun");
    let m_dec = make_market_ref(&event, "mkt-dec");

    let mar_yes = make_leg(&m_mar, "leg-1", "Yes");
    let mar_no = make_leg(&m_mar, "leg-2", "No");
    let jun_yes = make_leg(&m_jun, "leg-3", "Cut 25bp");
    let jun_no = make_leg(&m_jun, "leg-4", "Hold");
    let dec_yes = make_leg(&m_dec, "leg-5", "Hike");
    let dec_no = make_leg(&m_dec, "leg-6", "No Hike");

    PredictionEventDetail {
        event,
        title: SmolStr::new_static("Fed Rate Decision"),
        markets: vec![
            PredictionMarket {
                market: m_mar,
                label: SmolStr::new_static("Mar 2026"),
                group_key: SmolStr::new_static("cut"),
                group_label: SmolStr::new_static("Rate Cut"),
                headline: true,
                open: true,
                default_leg: Some(mar_yes.leg.clone()),
                legs: vec![mar_yes, mar_no],
            },
            PredictionMarket {
                market: m_jun,
                label: SmolStr::new_static("Jun 2026"),
                group_key: SmolStr::new_static("cut"),
                group_label: SmolStr::new_static("Rate Cut"),
                headline: false,
                open: true,
                default_leg: Some(jun_yes.leg.clone()),
                legs: vec![jun_yes, jun_no],
            },
            PredictionMarket {
                market: m_dec,
                label: SmolStr::new_static("Dec 2026"),
                group_key: SmolStr::new_static("hike"),
                group_label: SmolStr::new_static("Rate Hike"),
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
    let btc_event = make_event_ref("evt-btc-150k");
    vec![
        PredictionEventCard {
            event: fed_event,
            title: SmolStr::new_static("Fed Rate Decision"),
            category: PredictionCategory {
                key: SmolStr::new_static("macro"),
                label: SmolStr::new_static("Macro"),
            },
            end_time: Some(ts(1_790_000_000_000)),
            volume: Some(parse_dec("1500000")),
            liquidity: Some(parse_dec("420000")),
            options: vec![
                PredictionOptionSummary {
                    label: SmolStr::new_static("Yes"),
                    probability: Some(parse_dec("0.62")),
                },
                PredictionOptionSummary {
                    label: SmolStr::new_static("No"),
                    probability: Some(parse_dec("0.38")),
                },
            ],
        },
        PredictionEventCard {
            event: btc_event,
            title: SmolStr::new_static("Bitcoin above 150k"),
            category: PredictionCategory {
                key: SmolStr::new_static("crypto"),
                label: SmolStr::new_static("Crypto"),
            },
            end_time: Some(ts(1_790_000_000_000)),
            volume: Some(parse_dec("980000")),
            liquidity: Some(parse_dec("310000")),
            options: vec![PredictionOptionSummary {
                label: SmolStr::new_static("Yes"),
                probability: Some(parse_dec("0.41")),
            }],
        },
    ]
}

fn make_series_for_legs(legs: &[PredictionLegRef]) -> Vec<PredictionSeries> {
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
                        timestamp: ts(base_ts + step * 300_000),
                        probability: parse_dec(&format!("{p:.2}")),
                    }
                })
                .collect();
            PredictionSeries {
                leg: leg.clone(),
                points,
            }
        })
        .collect()
}

fn make_sample_order_book(leg: PredictionLegRef) -> PredictionOrderBook {
    PredictionOrderBook {
        leg,
        tick_size: parse_dec("0.01"),
        asks: vec![
            OrderBookLevel {
                price: parse_dec("0.63"),
                quantity: parse_dec("120"),
            },
            OrderBookLevel {
                price: parse_dec("0.64"),
                quantity: parse_dec("240"),
            },
            OrderBookLevel {
                price: parse_dec("0.68"),
                quantity: parse_dec("310"),
            },
            OrderBookLevel {
                price: parse_dec("0.72"),
                quantity: parse_dec("180"),
            },
        ],
        bids: vec![
            OrderBookLevel {
                price: parse_dec("0.61"),
                quantity: parse_dec("150"),
            },
            OrderBookLevel {
                price: parse_dec("0.60"),
                quantity: parse_dec("280"),
            },
            OrderBookLevel {
                price: parse_dec("0.55"),
                quantity: parse_dec("220"),
            },
            OrderBookLevel {
                price: parse_dec("0.51"),
                quantity: parse_dec("400"),
            },
        ],
        last_trade_price: Some(parse_dec("0.62")),
        timestamp: ts(1_770_000_000_000),
    }
}

type EventsHandler =
    Arc<dyn Fn(&PredictionEventsQuery) -> Result<PredictionEventsPage, MarketError> + Send + Sync>;
type EventHandler =
    Arc<dyn Fn(&PredictionEventRef) -> Result<PredictionEventDetail, MarketError> + Send + Sync>;
type SeriesHandler = Arc<
    dyn Fn(
            &PredictionEventRef,
            &[PredictionLegRef],
            PredictionRange,
        ) -> Result<Vec<PredictionSeries>, MarketError>
        + Send
        + Sync,
>;
type BookHandler = Arc<
    dyn Fn(
            &PredictionEventRef,
            &[PredictionLegRef],
            &PredictionLegRef,
        ) -> Result<PredictionOrderBook, MarketError>
        + Send
        + Sync,
>;

struct ScriptedPredictionSource {
    inner: Arc<InMemoryMarketHub>,
    on_events: Option<EventsHandler>,
    on_event: Option<EventHandler>,
    on_series: Option<SeriesHandler>,
    on_book: Option<BookHandler>,
}

impl MarketDataSource for ScriptedPredictionSource {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.inner.candles(query)
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.inner.subscribe_candles(listing, timeframe, adjustment)
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        self.inner.order_book(listing, depth)
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.inner.subscribe_order_book(listing, depth)
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.inner.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.inner.subscribe_trades(listing)
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.inner.subscribe_force_orders(route)
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.inner.ticker(listing)
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        self.inner.all_tickers(route)
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.inner.subscribe_ticker(listing)
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.inner.open_interest(query)
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_account_ratio(query)
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_position_ratio(query)
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.long_short_account_ratio(query)
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.inner.taker_volume(query)
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        if let Some(handler) = &self.on_events {
            let res = handler(&query);
            return Box::pin(async move { res });
        }
        self.inner.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        if let Some(handler) = &self.on_event {
            let res = handler(&event);
            return Box::pin(async move { res });
        }
        self.inner.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        if let Some(handler) = &self.on_series {
            let res = handler(&event, &legs, range);
            return Box::pin(async move { res });
        }
        self.inner.prediction_series(event, legs, range)
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.inner.subscribe_prediction_series(event, legs)
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        if let Some(handler) = &self.on_book {
            let res = handler(&event, &legs, &leg);
            return Box::pin(async move { res });
        }
        self.inner.prediction_order_book(event, legs, leg)
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.inner.subscribe_prediction_order_book(event, legs, leg)
    }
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
        .expect("decode saved config")
}

fn click_exact_option(harness: &mut WidgetHarness, label: &str) {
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
        PredictionMarketWidget::DESCRIPTOR.id.as_str(),
        "kytrix.prediction_market"
    );
    assert_eq!(
        PredictionMarketWidget::DESCRIPTOR.display_name_key,
        "widget.names.prediction_market"
    );
    assert_eq!(
        PredictionMarketWidget::DESCRIPTOR.category,
        WidgetCategory::Macro
    );
    assert_eq!(
        PredictionMarketWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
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

    let mut orphan_title_cfg = PredictionMarketConfig {
        event: None,
        event_title: Some(SmolStr::new_static("Orphan")),
        market: Some(make_market_ref(&event, "mkt-orphan")),
        ..PredictionMarketConfig::default()
    };
    assert!(orphan_title_cfg.normalize());
    assert!(orphan_title_cfg.event_title.is_none());
    assert!(orphan_title_cfg.market.is_none());
    assert!(!orphan_title_cfg.normalize());

    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode config");
    let decoded = encoded
        .decode::<PredictionMarketConfig>()
        .expect("decode config");
    assert_eq!(decoded, cfg);

    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"corrupt"}"#,
    )
    .expect("envelope parse");
    assert_eq!(
        decode_or_default::<PredictionMarketConfig>(Some(malformed)),
        PredictionMarketConfig::default()
    );

    let market_ref = make_market_ref(&event, "mkt-1");
    let book = make_sample_order_book(make_leg_ref(&market_ref, "leg-1"));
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

    let mkt14 = make_market_ref(&event, "mkt-14");
    let mut legs = Vec::with_capacity(14);
    let mut series = Vec::with_capacity(14);
    for i in 0..14_u8 {
        let leg = make_leg(&mkt14, &format!("leg-{i}"), &format!("Candidate {i}"));
        series.push(PredictionSeries {
            leg: leg.leg.clone(),
            points: vec![PredictionPricePoint {
                timestamp: ts(1_770_000_000_000),
                probability: parse_dec("0.10"),
            }],
        });
        legs.push(leg);
    }
    let market = PredictionMarket {
        market: mkt14,
        label: SmolStr::new_static("Primary"),
        group_key: SmolStr::new_static("main"),
        group_label: SmolStr::new_static("Main"),
        headline: true,
        open: true,
        default_leg: Some(legs[0].leg.clone()),
        legs,
    };
    let event_detail = PredictionEventDetail {
        event,
        title: SmolStr::new_static("14-way"),
        markets: vec![market.clone()],
    };
    let snap = PredictionMarketSnapshot::from_loaded(
        1,
        PredictionRange::All,
        event_detail,
        market,
        series,
    );
    assert_eq!(snap.series.len(), MAX_SERIES);
    assert_eq!(snap.omitted, 2);
    assert!(!PredictionMarketError::UnsupportedCapability.is_retryable());
    assert!(
        PredictionMarketError::Timeout { seconds: 10 }.is_retryable()
            && PredictionMarketError::Disconnected.is_retryable()
    );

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

proptest! {
    #[test]
    fn prop_config_normalize_codec_and_step_polyline_invariants(
        ratio in prop::num::f32::ANY,
        grouping in 0_u32..200_u32,
        has_event in any::<bool>(),
        same_market_event in any::<bool>(),
        visible in any::<bool>(),
        range_idx in 0_usize..6_usize,
        split_x in 0.0_f32..300.0_f32,
    ) {
        let clamped = clamp_order_book_ratio(ratio);
        prop_assert!(clamped.is_finite());
        prop_assert!((MIN_ORDER_BOOK_RATIO..=MAX_ORDER_BOOK_RATIO).contains(&clamped));

        let range = [
            PredictionRange::Hour1,
            PredictionRange::Hour6,
            PredictionRange::Day1,
            PredictionRange::Week1,
            PredictionRange::Month1,
            PredictionRange::All,
        ][range_idx];
        let e1 = make_event_ref("evt-a");
        let e2 = make_event_ref("evt-b");
        let mut cfg = PredictionMarketConfig {
            event: has_event.then(|| e1.clone()),
            event_title: Some(SmolStr::new_static("Event A")),
            market: Some(make_market_ref(
                if same_market_event { &e1 } else { &e2 },
                "mkt-x",
            )),
            range,
            order_book_visible: visible,
            order_book_ratio: ratio,
            order_book_grouping: grouping,
        };
        let _changed = cfg.normalize();
        prop_assert!(!cfg.normalize());
        prop_assert!(cfg.order_book_ratio.is_finite());
        prop_assert!(
            (MIN_ORDER_BOOK_RATIO..=MAX_ORDER_BOOK_RATIO).contains(&cfg.order_book_ratio)
        );
        prop_assert!(GROUPING_MULTIPLIERS.contains(&cfg.order_book_grouping));
        if !GROUPING_MULTIPLIERS.contains(&grouping) {
            prop_assert_eq!(cfg.order_book_grouping, DEFAULT_ORDER_BOOK_GROUPING);
        }
        if !has_event {
            prop_assert!(cfg.event_title.is_none());
            prop_assert!(cfg.market.is_none());
        } else if !same_market_event {
            prop_assert!(cfg.market.is_none());
        }

        let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
        let decoded: PredictionMarketConfig = encoded.decode().expect("decode");
        prop_assert_eq!(decoded, cfg);

        let screen = vec![
            LogicalPoint::new(px(0.0), px(40.0)),
            LogicalPoint::new(px(150.0), px(80.0)),
            LogicalPoint::new(px(300.0), px(20.0)),
        ];
        let step = build_step_polyline(&screen);
        let (past, future) = split_step_polyline(&step, split_x);
        if !past.is_empty() && !future.is_empty() {
            prop_assert_eq!(past.last(), future.first());
        }
    }
}

#[test]
fn waiting_to_loaded_dialog_search_select_live_updates_and_a11y() {
    let hub = Arc::new(InMemoryMarketHub::new());
    let seen_searches: Arc<Mutex<Vec<Option<SmolStr>>>> = Arc::new(Mutex::new(Vec::new()));
    let event_detail = make_fed_event_detail();
    let mar_yes_leg = event_detail.markets[0].legs[0].leg.clone();

    let scripted = {
        let seen_searches = Arc::clone(&seen_searches);
        Arc::new(ScriptedPredictionSource {
            inner: Arc::clone(&hub),
            on_events: Some(Arc::new(move |q| {
                seen_searches.lock().unwrap().push(q.search.clone());
                let mut cards = make_event_cards();
                if let Some(needle) = q.search.as_deref() {
                    let needle = needle.to_ascii_lowercase();
                    cards.retain(|c| c.title.to_ascii_lowercase().contains(&needle));
                }
                Ok(PredictionEventsPage {
                    events: cards,
                    categories: vec![
                        PredictionCategory {
                            key: SmolStr::new_static("macro"),
                            label: SmolStr::new_static("Macro"),
                        },
                        PredictionCategory {
                            key: SmolStr::new_static("crypto"),
                            label: SmolStr::new_static("Crypto"),
                        },
                    ],
                    next_cursor: None,
                })
            })),
            on_event: Some(Arc::new(move |_| Ok(event_detail.clone()))),
            on_series: Some(Arc::new(move |_, legs, _| Ok(make_series_for_legs(legs)))),
            on_book: Some(Arc::new(move |_, _, leg| {
                Ok(make_sample_order_book(leg.clone()))
            })),
        })
    };

    let hub_for_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<PredictionMarketWidget>(
        i18n_locales::catalog::embedded(),
        PredictionMarketConfig::default(),
        move |_rt, services, _host| {
            services
                .insert::<dyn CatalogReader>(Arc::clone(&hub_for_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(scripted as Arc<dyn MarketDataSource>);
        },
    );

    assert_contains_text(harness.window(), "Market participant");
    let idle = harness.pump_until_idle(30);
    assert!(idle.idle);

    hub.set_catalog(vec![polymarket_scope()], Vec::new());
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
        leg: mar_yes_leg,
        points: vec![PredictionPricePoint {
            timestamp: ts(1_770_005_000_000),
            probability: parse_dec("0.79"),
        }],
    }];
    assert_eq!(
        hub.state
            .read()
            .pred_series_producers
            .last()
            .expect("series producer")
            .try_push(live_series),
        PushOutcome::Delivered
    );

    let live_book = vec![PredictionOrderBookUpdate::Levels {
        bids: vec![OrderBookLevel {
            price: parse_dec("0.62"),
            quantity: parse_dec("999"),
        }],
        asks: vec![],
        timestamp: ts(1_770_005_000_000),
    }];
    assert_eq!(
        hub.state
            .read()
            .pred_book_producers
            .last()
            .expect("book producer")
            .try_push(live_book),
        PushOutcome::Delivered
    );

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
    let event_detail = make_fed_event_detail();
    let seen_ranges: Arc<Mutex<Vec<PredictionRange>>> = Arc::new(Mutex::new(Vec::new()));
    let hub = Arc::new(InMemoryMarketHub::new());
    hub.set_catalog(vec![polymarket_scope()], Vec::new());

    let scripted = {
        let seen_ranges = Arc::clone(&seen_ranges);
        let event_detail = event_detail.clone();
        Arc::new(ScriptedPredictionSource {
            inner: Arc::clone(&hub),
            on_events: None,
            on_event: Some(Arc::new(move |_| Ok(event_detail.clone()))),
            on_series: Some(Arc::new(move |_, legs, range| {
                seen_ranges.lock().unwrap().push(range);
                Ok(make_series_for_legs(legs))
            })),
            on_book: Some(Arc::new(move |_, _, leg| {
                Ok(make_sample_order_book(leg.clone()))
            })),
        })
    };

    let cfg = PredictionMarketConfig {
        event: Some(event_detail.event.clone()),
        event_title: Some(event_detail.title),
        market: None,
        range: PredictionRange::All,
        order_book_visible: true,
        order_book_ratio: 0.5,
        order_book_grouping: 1,
    };

    let mut harness = WidgetHarness::for_widget::<PredictionMarketWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_rt, services, _host| {
            services.insert::<dyn CatalogReader>(hub as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(scripted as Arc<dyn MarketDataSource>);
        },
    );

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
    let event_detail = make_fed_event_detail();
    let hub = Arc::new(InMemoryMarketHub::new());
    hub.set_catalog(vec![polymarket_scope()], Vec::new());

    let scripted = {
        let event_detail = event_detail.clone();
        Arc::new(ScriptedPredictionSource {
            inner: Arc::clone(&hub),
            on_events: None,
            on_event: Some(Arc::new(move |_| Ok(event_detail.clone()))),
            on_series: Some(Arc::new(move |_, legs, _| Ok(make_series_for_legs(legs)))),
            on_book: Some(Arc::new(move |_, _, leg| {
                Ok(make_sample_order_book(leg.clone()))
            })),
        })
    };

    let cfg = PredictionMarketConfig {
        event: Some(event_detail.event.clone()),
        event_title: Some(event_detail.title),
        market: None,
        range: PredictionRange::All,
        order_book_visible: false,
        order_book_ratio: 0.5,
        order_book_grouping: 1,
    };

    let mut harness = WidgetHarness::for_widget::<PredictionMarketWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_rt, services, _host| {
            services.insert::<dyn CatalogReader>(hub as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(scripted as Arc<dyn MarketDataSource>);
        },
    );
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
    let event_detail = make_fed_event_detail();
    let event_attempts = Arc::new(AtomicUsize::new(0));
    let book_mode = Arc::new(AtomicUsize::new(0));
    let hub = Arc::new(InMemoryMarketHub::new());
    hub.set_catalog(vec![polymarket_scope()], Vec::new());

    let scripted = {
        let event_detail = event_detail.clone();
        let event_attempts = Arc::clone(&event_attempts);
        let book_mode = Arc::clone(&book_mode);
        Arc::new(ScriptedPredictionSource {
            inner: Arc::clone(&hub),
            on_events: None,
            on_event: Some(Arc::new(move |_| {
                let attempt = event_attempts.fetch_add(1, Ordering::AcqRel) + 1;
                if attempt == 1 {
                    return Err(MarketError::Network {
                        reason: SmolStr::new_static("upstream unavailable"),
                        retryable: true,
                    });
                }
                Ok(event_detail.clone())
            })),
            on_series: Some(Arc::new(move |_, legs, _| Ok(make_series_for_legs(legs)))),
            on_book: Some(Arc::new(move |_, _, leg| {
                match book_mode.load(Ordering::Acquire) {
                    0 => Err(MarketError::NoOrderBook),
                    1 => Err(MarketError::Network {
                        reason: SmolStr::new_static("book backend down"),
                        retryable: true,
                    }),
                    _ => Ok(make_sample_order_book(leg.clone())),
                }
            })),
        })
    };

    let cfg = PredictionMarketConfig {
        event: Some(event_detail.event.clone()),
        event_title: Some(event_detail.title),
        market: None,
        range: PredictionRange::All,
        order_book_visible: true,
        order_book_ratio: 0.5,
        order_book_grouping: 1,
    };

    let mut harness = WidgetHarness::for_widget::<PredictionMarketWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_rt, services, _host| {
            services.insert::<dyn CatalogReader>(hub as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(scripted as Arc<dyn MarketDataSource>);
        },
    );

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
    let event_detail = make_fed_event_detail();
    let fail_fetches = Arc::new(AtomicBool::new(false));
    let hub = Arc::new(InMemoryMarketHub::new());
    hub.set_catalog(vec![polymarket_scope()], Vec::new());

    let scripted = {
        let event_detail = event_detail.clone();
        let fail_fetches_1 = Arc::clone(&fail_fetches);
        let fail_fetches_2 = Arc::clone(&fail_fetches);
        let fail_fetches_3 = Arc::clone(&fail_fetches);
        Arc::new(ScriptedPredictionSource {
            inner: Arc::clone(&hub),
            on_events: None,
            on_event: Some(Arc::new(move |_| {
                if fail_fetches_1.load(Ordering::Acquire) {
                    return Err(MarketError::Network {
                        reason: SmolStr::new_static("temporarily blocked"),
                        retryable: true,
                    });
                }
                Ok(event_detail.clone())
            })),
            on_series: Some(Arc::new(move |_, legs, _| {
                if fail_fetches_2.load(Ordering::Acquire) {
                    return Err(MarketError::Network {
                        reason: SmolStr::new_static("temporarily blocked"),
                        retryable: true,
                    });
                }
                Ok(make_series_for_legs(legs))
            })),
            on_book: Some(Arc::new(move |_, _, leg| {
                if fail_fetches_3.load(Ordering::Acquire) {
                    return Err(MarketError::Network {
                        reason: SmolStr::new_static("temporarily blocked"),
                        retryable: true,
                    });
                }
                Ok(make_sample_order_book(leg.clone()))
            })),
        })
    };

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PredictionMarketWidget>()
        .expect("register widget");

    let cfg_a = PredictionMarketConfig {
        event: Some(event_detail.event.clone()),
        event_title: Some(event_detail.title),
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
        widget_defaults: Default::default(),
    };

    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| {
            services.insert::<dyn CatalogReader>(hub as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(scripted as Arc<dyn MarketDataSource>);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("Yes")) && texts.iter().any(|t| t.contains("63¢"))
    });

    harness.run_standard_ui_gates();
    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "订单簿");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(Locale::En);

    {
        let (window, reactive) = harness
            .headless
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

fn drag_pm_scrollbar(
    harness: &mut WidgetHarness,
    sb: &ui::controls::scrollbar::OverlayScrollbarHandle,
    dy: f32,
) {
    let dpr = harness.window().scale().value().max(1.0);
    let hit_ov = harness
        .window()
        .node_motion(sb.hit_target())
        .rect_override()
        .expect("hit target rect");
    let cx = (hit_ov[0] + hit_ov[2] * 0.5) / dpr;
    let cy = (hit_ov[1] + hit_ov[3] * 0.5) / dpr;
    let start = LogicalPoint::new(px(cx), px(cy));
    let end = LogicalPoint::new(px(cx), px(cy + dy));
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: start,
            modifiers: ui::event::Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: start,
            button: ui::event::PointerButton::Primary,
            modifiers: ui::event::Modifiers::empty(),
        },
    );
    harness.pump_frames(1, 16.6);
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: end,
            modifiers: ui::event::Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: end,
            button: ui::event::PointerButton::Primary,
            modifiers: ui::event::Modifiers::empty(),
        },
    );
    harness.pump_until_idle(60);
}

#[test]
fn dialog_persistent_virtual_list_and_book_floating_scrollbar() {
    let hub = Arc::new(InMemoryMarketHub::new());
    hub.set_catalog(vec![polymarket_scope()], vec![]);
    let event_detail = make_fed_event_detail();
    let cfg = PredictionMarketConfig {
        event: Some(event_detail.event.clone()),
        event_title: Some(event_detail.title.clone()),
        order_book_visible: true,
        order_book_ratio: 0.45,
        ..PredictionMarketConfig::default()
    };

    let scripted = {
        Arc::new(ScriptedPredictionSource {
            inner: Arc::clone(&hub),
            on_events: Some(Arc::new(move |_| {
                let cards: Vec<PredictionEventCard> = (0..24)
                    .map(|idx| {
                        let id = format!("evt-{idx:02}");
                        PredictionEventCard {
                            event: make_event_ref(&id),
                            title: SmolStr::new(format!("Event #{idx:02}")),
                            category: PredictionCategory {
                                key: SmolStr::new_static("macro"),
                                label: SmolStr::new_static("Macro"),
                            },
                            end_time: Some(ts(1_790_000_000_000)),
                            volume: Some(parse_dec("100000")),
                            liquidity: Some(parse_dec("50000")),
                            options: vec![PredictionOptionSummary {
                                label: SmolStr::new_static("Yes"),
                                probability: Some(parse_dec("0.50")),
                            }],
                        }
                    })
                    .collect();
                Ok(PredictionEventsPage {
                    events: cards,
                    categories: Vec::new(),
                    next_cursor: None,
                })
            })),
            on_event: Some(Arc::new(move |_| Ok(event_detail.clone()))),
            on_series: Some(Arc::new(move |_, legs, _| Ok(make_series_for_legs(legs)))),
            on_book: Some(Arc::new(move |_, _, leg| {
                let asks: Vec<OrderBookLevel> = (0..30)
                    .map(|i| OrderBookLevel {
                        price: parse_dec(&format!("0.{:02}", 61 + i)),
                        quantity: parse_dec("100"),
                    })
                    .collect();
                let bids: Vec<OrderBookLevel> = (0..30)
                    .map(|i| OrderBookLevel {
                        price: parse_dec(&format!("0.{:02}", 59 - i)),
                        quantity: parse_dec("100"),
                    })
                    .collect();
                Ok(PredictionOrderBook {
                    leg: leg.clone(),
                    tick_size: parse_dec("0.01"),
                    asks,
                    bids,
                    last_trade_price: Some(parse_dec("0.60")),
                    timestamp: ts(1_770_000_000_000),
                })
            })),
        })
    };

    let mut harness = WidgetHarness::for_widget::<PredictionMarketWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        move |_, s, _| {
            s.insert::<dyn CatalogReader>(Arc::clone(&hub) as Arc<dyn CatalogReader>);
            s.insert::<dyn MarketDataSource>(Arc::clone(&scripted) as Arc<dyn MarketDataSource>);
        },
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("61¢"))
    });
    harness.pump_until_idle(60);

    let book_sb = harness
        .manager
        .stage()
        .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
        .expect("pm")
        .book_scrollbar()
        .clone();
    assert!(book_sb.is_visible());

    drag_pm_scrollbar(&mut harness, &book_sb, 500.0);
    {
        let pm = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .expect("pm");
        assert!(pm.book_scroll_offset() > 0);
    }
    assert_contains_text(harness.window(), "90¢");
    assert_contains_text(harness.window(), "30¢");

    harness.click_a11y(accesskit::Role::Button, "Order book");
    harness.pump_until_idle(60);
    assert!(!book_sb.is_visible());

    harness.click_a11y(accesskit::Role::Button, "Order book");
    harness.pump_until_idle(60);
    assert!(book_sb.is_visible());

    harness.click_text("Fed Rate Decision");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Event #00"))
    });
    harness.pump_until_idle(60);

    let dialog_sb = harness
        .manager
        .stage()
        .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
        .expect("pm")
        .dialog_list_scrollbar()
        .cloned()
        .expect("dialog scrollbar");
    assert!(dialog_sb.is_visible());
    let thumb_before = dialog_sb.thumb();

    drag_pm_scrollbar(&mut harness, &dialog_sb, 500.0);
    {
        let pm = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .expect("pm");
        assert!(pm.dialog_list_scroll_y().unwrap_or(0.0) > 0.0);
        let sb_after = pm.dialog_list_scrollbar().expect("dialog scrollbar");
        assert_eq!(sb_after.thumb(), thumb_before);
        assert!(harness.window().is_alive(thumb_before));
    }
    assert_contains_text(harness.window(), "Event #23");
}
