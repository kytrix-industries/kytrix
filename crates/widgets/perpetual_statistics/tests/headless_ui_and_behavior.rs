use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use data_core::{BoxFuture, DataStream, Decimal, UnixMillis, parse_decimal};
use i18n::Locale;
use market_model::{
    Adjustment, BINANCE_SPOT, BINANCE_USD_M_PERP, Candle, CandleQuery, CapabilityId, CatalogReader,
    ForceOrder, Instrument, InstrumentSelection, ListingInfo, ListingKey, ListingStatus,
    LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade, OpenInterestPoint,
    OrderBookSnapshot, OrderBookUpdate, PredictionEventDetail, PredictionEventRef,
    PredictionEventsPage, PredictionEventsQuery, PredictionLegRef, PredictionOrderBook,
    PredictionOrderBookUpdate, PredictionRange, PredictionSeries, QuantityKind, ScopeDescriptor,
    StatisticsTimeFrame, StatsQuery, TakerVolumePoint, Ticker, TimeFrame, VenueId, VenueRoute,
    test_support::FakeMarketHub, venue_descriptor,
};
use perpetual_statistics::{
    DEFAULT_TIMEFRAME, LongShortAccountRatioWidget, OpenInterestWidget, POINT_LIMIT,
    PerpetualStatisticsTabConfig, TIMEFRAMES, TakerVolumeWidget, TopTraderAccountRatioWidget,
    TopTraderPositionRatioWidget,
    model::{
        StatisticsSeries, format_axis_time, format_compact, format_countdown, format_ratio,
        format_share, format_tooltip_time, normalize_long_short_ratio, normalize_open_interest,
        ratio_shares,
    },
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    event::InputKind,
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalRect, LogicalSize, px},
};
use widget::{
    descriptor::{InstrumentCapabilitySpec, InstrumentKindFilter, InstrumentRole, WidgetCategory},
    identity::{PaneId, TabId, WidgetId, WorkspaceId},
    pane::{SplitPlacement, StageEnv},
    persistence::SplitOrientation,
    prelude::*,
    registry::WidgetRegistry,
    test_support::{
        WidgetTestHarness, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
        assert_region_changed, assert_region_non_uniform, find_node_by_a11y,
    },
};

const BASE_TS_MS: i64 = 1_704_067_200_000;

fn parse_dec(text: &str) -> Decimal {
    parse_decimal(text).expect("valid decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid timestamp")
}

fn binance_perp_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP)
}

fn binance_spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT)
}

fn binance_perp_scope() -> ScopeDescriptor {
    let caps = venue_descriptor(VenueId::Binance)
        .scopes
        .iter()
        .find(|s| s.scope == BINANCE_USD_M_PERP)
        .expect("binance perp scope")
        .capabilities;
    ScopeDescriptor {
        route: binance_perp_route(),
        capabilities: caps,
        has_catalog: true,
    }
}

fn binance_spot_scope() -> ScopeDescriptor {
    let caps = venue_descriptor(VenueId::Binance)
        .scopes
        .iter()
        .find(|s| s.scope == BINANCE_SPOT)
        .expect("binance spot scope")
        .capabilities;
    ScopeDescriptor {
        route: binance_spot_route(),
        capabilities: caps,
        has_catalog: true,
    }
}

fn perp_listing(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: SmolStr::new(quote),
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: parse_dec("0.01"),
        qty_step: parse_dec("0.01"),
        contract_size: Some(Decimal::ONE),
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: binance_perp_scope().capabilities,
    }
}

fn spot_listing(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: parse_dec("0.01"),
        qty_step: parse_dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: binance_spot_scope().capabilities,
    }
}

fn sample_open_interest(base_qty: f64, base_notional: f64) -> Vec<OpenInterestPoint> {
    (0..30)
        .map(|i| {
            let qty = format!("{:.2}", base_qty + (i as f64) * 12.5);
            let notional = format!("{:.2}", base_notional + (i as f64) * 550_000.0);
            OpenInterestPoint {
                timestamp: ts(BASE_TS_MS + (i as i64) * 300_000),
                quantity: parse_dec(&qty),
                notional: Some(parse_dec(&notional)),
            }
        })
        .collect()
}

fn sample_ratios(base_ratio: f64) -> Vec<LongShortRatioPoint> {
    (0..30)
        .map(|i| {
            let ratio_val = base_ratio + ((i % 7) as f64) * 0.08;
            let text = format!("{ratio_val:.3}");
            LongShortRatioPoint {
                timestamp: ts(BASE_TS_MS + (i as i64) * 300_000),
                ratio: parse_dec(&text),
            }
        })
        .collect()
}

fn sample_taker_volume(base_buy: f64, base_sell: f64) -> Vec<TakerVolumePoint> {
    (0..30)
        .map(|i| {
            let buy = format!("{:.2}", base_buy + ((i % 5) as f64) * 45.25);
            let sell = format!("{:.2}", base_sell + ((i % 4) as f64) * 38.50);
            TakerVolumePoint {
                timestamp: ts(BASE_TS_MS + (i as i64) * 300_000),
                buy_volume: parse_dec(&buy),
                sell_volume: parse_dec(&sell),
            }
        })
        .collect()
}

type OpenInterestHandler =
    Arc<dyn Fn(&StatsQuery) -> Result<Vec<OpenInterestPoint>, MarketError> + Send + Sync>;

struct ScriptedMarketSource {
    inner: Arc<FakeMarketHub>,
    on_open_interest: Option<OpenInterestHandler>,
}

impl MarketDataSource for ScriptedMarketSource {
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
        if let Some(handler) = &self.on_open_interest {
            let res = handler(&query);
            return Box::pin(async move { res });
        }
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
        self.inner.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.inner.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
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

fn tab_entry(
    selection: Option<InstrumentSelection>,
    config: &PerpetualStatisticsTabConfig,
) -> InstrumentTabEntry<PerpetualStatisticsTabConfig> {
    InstrumentTabEntry {
        id: TabId::generate(),
        selection,
        pinned: true,
        config: config.clone(),
    }
}

fn extract_first_tab_config(doc: &WorkspacesDocument) -> PerpetualStatisticsTabConfig {
    let entry = doc.entries.first().expect("workspace entry");
    let WorkspaceLayout::Pane { pane } = &entry.layout else {
        panic!("expected single pane layout");
    };
    let PaneContentSpec::Widget {
        config: Some(encoded),
        ..
    } = &pane.content
    else {
        panic!("expected widget config");
    };
    let decoded: InstrumentTabsConfig<PerpetualStatisticsTabConfig> =
        encoded.decode().expect("decode tabs config");
    decoded.tabs[0].config.clone()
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

fn canvas_rect(harness: &WidgetTestHarness) -> LogicalRect {
    let canvas = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Perpetual statistics chart",
    )
    .expect("visible chart canvas node");
    LogicalRect::new(
        px(canvas.x),
        px(canvas.y),
        px(canvas.width),
        px(canvas.height),
    )
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct SpotPublisherConfig {
    #[serde(rename = "tag", default)]
    tag: SmolStr,
}

impl WidgetConfig for SpotPublisherConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct SpotPublisherBody;

impl InstrumentTabBehavior for SpotPublisherBody {
    type TabConfig = SpotPublisherConfig;
    type TabWarm = ();

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        tab.status = WidgetStatusState::Ready;
        tab.has_content = true;
        ctx.set_status(WidgetStatusState::Ready, true);
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

struct SpotPublisherWidget {
    tabs: InstrumentTabs<SpotPublisherConfig, ()>,
    body: SpotPublisherBody,
}

impl SpotPublisherWidget {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::OrderBook);

    fn add_tab(
        &mut self,
        selection: Option<InstrumentSelection>,
        pinned: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> TabId {
        self.tabs
            .add_tab(selection, pinned, true, &mut self.body, ctx)
    }
}

impl Widget for SpotPublisherWidget {
    type Config = InstrumentTabsConfig<SpotPublisherConfig>;
    type Warm = InstrumentTabsWarm<()>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.test.spot_publisher"),
        "widget.names.order_book",
        WidgetCategory::Market,
        IconName::Layers,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = SpotPublisherBody;
        let tabs = InstrumentTabs::mount(
            init.header_slot,
            init.config,
            init.warm,
            InstrumentTabsOptions {
                widget_id: Self::DESCRIPTOR.id.clone(),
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

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.unmount(&mut self.body, ctx);
    }
}

#[test]
fn descriptors_config_serialization_and_perpetual_only_filters() {
    let expected: [(WidgetDescriptor, &str, CapabilityId); 5] = [
        (
            OpenInterestWidget::DESCRIPTOR,
            "kytrix.open_interest",
            CapabilityId::OpenInterest,
        ),
        (
            TopTraderAccountRatioWidget::DESCRIPTOR,
            "kytrix.top_trader_account_ratio",
            CapabilityId::TopTraderAccountRatio,
        ),
        (
            TopTraderPositionRatioWidget::DESCRIPTOR,
            "kytrix.top_trader_position_ratio",
            CapabilityId::TopTraderPositionRatio,
        ),
        (
            LongShortAccountRatioWidget::DESCRIPTOR,
            "kytrix.long_short_account_ratio",
            CapabilityId::LongShortAccountRatio,
        ),
        (
            TakerVolumeWidget::DESCRIPTOR,
            "kytrix.taker_volume",
            CapabilityId::TakerVolume,
        ),
    ];

    for (desc, id, cap) in expected {
        assert_eq!(desc.id.as_str(), id);
        assert_eq!(desc.category, WidgetCategory::Derivatives);
        assert_eq!(desc.config_schema_version, WidgetConfigSchemaVersion::V1);
        assert_eq!(
            desc.instrument_role,
            InstrumentRole::Follow(
                InstrumentCapabilitySpec::new(cap)
                    .with_kind_filter(InstrumentKindFilter::PerpetualOnly)
            )
        );
    }

    assert_eq!(TIMEFRAMES.len(), 9);
    assert_eq!(
        PerpetualStatisticsTabConfig::default().timeframe,
        DEFAULT_TIMEFRAME
    );
    let encoded = VersionedWidgetConfig::encode(&PerpetualStatisticsTabConfig {
        timeframe: StatisticsTimeFrame::Hour4,
    })
    .expect("encode");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::V1);
    let encoded_json = serde_json::to_string(&PerpetualStatisticsTabConfig {
        timeframe: StatisticsTimeFrame::Hour4,
    })
    .expect("serialize config");
    assert!(encoded_json.contains("\"timeframe\":\"4h\""));
    let decoded: PerpetualStatisticsTabConfig = encoded.decode().expect("decode config");
    assert_eq!(decoded.timeframe, StatisticsTimeFrame::Hour4);

    let invalid: VersionedWidgetConfig = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "payload": r#"{"timeframe":"99x"}"#,
    }))
    .expect("versioned json");
    let fallback: PerpetualStatisticsTabConfig = decode_or_default(Some(invalid));
    assert_eq!(fallback.timeframe, StatisticsTimeFrame::Minute5);
}

#[test]
fn model_normalization_and_formatting_invariants() {
    let mut raw_oi = Vec::new();
    raw_oi.push(OpenInterestPoint {
        timestamp: UnixMillis::ZERO,
        quantity: parse_dec("99.0"),
        notional: None,
    });
    for i in 0..35 {
        raw_oi.push(OpenInterestPoint {
            timestamp: ts(BASE_TS_MS + (i as i64) * 300_000),
            quantity: parse_dec(&format!("{}.00", 100 + i)),
            notional: Some(parse_dec(&format!("{}.00", 1_000 + i * 10))),
        });
    }
    raw_oi.push(OpenInterestPoint {
        timestamp: ts(BASE_TS_MS + 34 * 300_000),
        quantity: parse_dec("777.00"),
        notional: None,
    });

    let normalized_oi = normalize_open_interest(raw_oi).expect("normalize open interest");
    let StatisticsSeries::OpenInterest(points) = normalized_oi else {
        panic!("expected OpenInterest series");
    };
    assert_eq!(points.len(), usize::from(POINT_LIMIT));
    assert_eq!(points[0].timestamp.as_i64(), BASE_TS_MS + 5 * 300_000);
    assert_eq!(points[29].timestamp.as_i64(), BASE_TS_MS + 34 * 300_000);
    assert_eq!(points[29].quantity, parse_dec("777.00"));

    let raw_ratios = vec![
        LongShortRatioPoint {
            timestamp: ts(BASE_TS_MS),
            ratio: parse_dec("0"),
        },
        LongShortRatioPoint {
            timestamp: ts(BASE_TS_MS + 300_000),
            ratio: parse_dec("1.5"),
        },
    ];
    let normalized_ratio = normalize_long_short_ratio(raw_ratios).expect("normalize ratios");
    assert_eq!(normalized_ratio.len(), 2);
    assert_eq!(ratio_shares(parse_dec("0")), None);
    let (long_s, short_s) = ratio_shares(parse_dec("1.5")).expect("valid ratio shares");
    assert!((long_s - 0.6).abs() < 1e-6);
    assert!((short_s - 0.4).abs() < 1e-6);
    assert_eq!(format_share(long_s), "60.00%");
    assert_eq!(format_ratio(1.5), "1.500");
    assert_eq!(format_compact(2_500_000.0, 500_000.0), "2.5M");
    assert_eq!(format_countdown(60), "01:00");
    assert_eq!(format_countdown(5), "00:05");
    assert_eq!(format_axis_time(BASE_TS_MS, UtcOffset::UTC), "01-01 00:00");
    assert_eq!(
        format_tooltip_time(BASE_TS_MS, UtcOffset::from_hms(8, 0, 0).expect("offset")),
        "2024-01-01 08:00"
    );
}

fn verify_widget_end_to_end<
    W: Widget<Config = InstrumentTabsConfig<PerpetualStatisticsTabConfig>>,
>(
    expected_legend: &[&str],
    expected_stat_fragment: &str,
    expected_tooltip_fragment: &str,
    test_market_scheme_swap: bool,
) {
    let route = binance_perp_route();
    let btc = perp_listing(&route, "BTC", "USDT", "BTCUSDT");
    let btc_key = btc.key.clone();
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let hub = Arc::new(FakeMarketHub::new());
    hub.set_catalog(vec![binance_perp_scope()], vec![btc]);
    {
        let mut st = hub.state.write();
        st.open_interest.insert(
            btc_key.clone(),
            Ok(sample_open_interest(1_200.0, 48_000_000.0)),
        );
        st.top_trader_account_ratio
            .insert(btc_key.clone(), Ok(sample_ratios(1.35)));
        st.top_trader_position_ratio
            .insert(btc_key.clone(), Ok(sample_ratios(1.50)));
        st.long_short_account_ratio
            .insert(btc_key.clone(), Ok(sample_ratios(1.15)));
        st.taker_volume
            .insert(btc_key, Ok(sample_taker_volume(520.0, 410.0)));
    }

    let cfg = InstrumentTabsConfig::from_tabs(
        vec![tab_entry(
            Some(btc_sel),
            &PerpetualStatisticsTabConfig::default(),
        )],
        0,
    );
    let mut harness = WidgetTestHarness::for_widget::<W>(cfg, move |_runtime, services, _host| {
        services.insert::<dyn CatalogReader>(Arc::clone(&hub) as Arc<dyn CatalogReader>);
        services.insert::<dyn MarketDataSource>(hub as Arc<dyn MarketDataSource>);
    });

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains(expected_stat_fragment))
    });
    harness.pump_until_idle(60);

    for legend in expected_legend {
        assert_contains_text(harness.window(), legend);
    }
    assert_contains_text(harness.window(), "01-01 00:00");
    assert_no_visible_text_overlap(harness.window());

    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Canvas,
        "Perpetual statistics chart",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "Statistics interval",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Refresh statistics now",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Status,
        "Refresh countdown",
    );

    let rect = canvas_rect(&harness);
    let quiet_img = harness.readback();
    assert_not_blank(&quiet_img);
    assert_region_non_uniform(&quiet_img, rect);

    let hover_x = rect.origin.x.value() + rect.size.width.value() * 0.45;
    let hover_y = rect.origin.y.value() + rect.size.height.value() * 0.50;
    harness.hover(hover_x, hover_y);
    harness.pump_frames(2, 16.6);

    assert_contains_text(harness.window(), "2024-01-01");
    assert_contains_text(harness.window(), expected_tooltip_fragment);
    assert_no_visible_text_overlap(harness.window());

    let hovered_img = harness.readback();
    assert_region_changed(&quiet_img, &hovered_img, rect, 0.002);

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("valid offset"));
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "01-01 08:00");
    assert_contains_text(harness.window(), "2024-01-01 0");
    assert_no_visible_text_overlap(harness.window());
    harness.set_time_zone(UtcOffset::UTC);
    harness.pump_frames(2, 16.6);

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), "2024-01-01");

    if test_market_scheme_swap {
        let intl_img = harness.readback();
        {
            let (window, reactive) = harness
                .headless
                .window_and_reactive_mut(harness.win)
                .expect("window");
            harness.host.theme.toggle_market_scheme(reactive);
            harness
                .manager
                .refresh_theme_or_locale(window, reactive, &harness.host);
        }
        harness.pump_frames(2, 16.6);
        let asia_img = harness.readback();
        assert_region_changed(&intl_img, &asia_img, rect, 0.01);
        {
            let (window, reactive) = harness
                .headless
                .window_and_reactive_mut(harness.win)
                .expect("window");
            harness.host.theme.toggle_market_scheme(reactive);
            harness
                .manager
                .refresh_theme_or_locale(window, reactive, &harness.host);
        }
        harness.pump_frames(2, 16.6);
    }

    harness.set_reduce_motion(true);
    harness.run_standard_ui_gates();
    harness.resize(420.0, 340.0);
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());
    harness.resize(1280.0, 800.0);
    harness.pump_until_idle(60);
}

#[test]
fn open_interest_widget_ui_hover_timezone_and_gates() {
    verify_widget_end_to_end::<OpenInterestWidget>(
        &["Amount (BTC)", "Value (USDT)"],
        "1,562.50",
        "1,3",
        false,
    );
}

#[test]
fn top_trader_account_ratio_widget_ui_hover_scheme_and_gates() {
    verify_widget_end_to_end::<TopTraderAccountRatioWidget>(
        &["Long Accounts", "Short Accounts", "Account Ratio"],
        "1.430",
        "%",
        true,
    );
}

#[test]
fn top_trader_position_ratio_widget_ui_hover_and_gates() {
    verify_widget_end_to_end::<TopTraderPositionRatioWidget>(
        &["Long Positions", "Short Positions", "Position Ratio"],
        "1.580",
        "%",
        false,
    );
}

#[test]
fn long_short_account_ratio_widget_ui_hover_and_gates() {
    verify_widget_end_to_end::<LongShortAccountRatioWidget>(
        &["Long Accounts", "Short Accounts", "Account Ratio"],
        "1.230",
        "%",
        false,
    );
}

#[test]
fn taker_volume_widget_ui_hover_scheme_and_gates() {
    verify_widget_end_to_end::<TakerVolumeWidget>(
        &["Buy Volume (BTC)", "Sell Volume (BTC)"],
        "701.00",
        "5",
        true,
    );
}

#[test]
fn timeframe_select_persistence_manual_refresh_and_error_retry_flows() {
    let route = binance_perp_route();
    let btc = perp_listing(&route, "BTC", "USDT", "BTCUSDT");
    let btc_sel = InstrumentSelection {
        listing: btc.key.clone(),
    };

    let seen_timeframes: Arc<Mutex<Vec<StatisticsTimeFrame>>> = Arc::new(Mutex::new(Vec::new()));
    let call_counter = Arc::new(AtomicUsize::new(0));
    let fail_next = Arc::new(AtomicBool::new(false));
    let return_empty = Arc::new(AtomicBool::new(false));

    let hub = Arc::new(FakeMarketHub::new());
    hub.set_catalog(vec![binance_perp_scope()], vec![btc]);

    let scripted = {
        let seen_timeframes = Arc::clone(&seen_timeframes);
        let call_counter = Arc::clone(&call_counter);
        let fail_next = Arc::clone(&fail_next);
        let return_empty = Arc::clone(&return_empty);
        Arc::new(ScriptedMarketSource {
            inner: Arc::clone(&hub),
            on_open_interest: Some(Arc::new(move |query| {
                seen_timeframes.lock().unwrap().push(query.timeframe);
                let call = call_counter.fetch_add(1, Ordering::AcqRel) + 1;
                if fail_next.swap(false, Ordering::AcqRel) {
                    return Err(MarketError::RateLimited);
                }
                if return_empty.load(Ordering::Acquire) {
                    return Ok(Vec::new());
                }
                let base = match (query.timeframe, call) {
                    (StatisticsTimeFrame::Hour1, _) => 4_000.0,
                    (_, n) if n >= 2 => 2_500.0,
                    _ => 1_000.0,
                };
                Ok(sample_open_interest(base, base * 40_000.0))
            })),
        })
    };

    let mut harness = WidgetTestHarness::for_widget::<OpenInterestWidget>(
        InstrumentTabsConfig::from_tabs(
            vec![tab_entry(
                Some(btc_sel),
                &PerpetualStatisticsTabConfig::default(),
            )],
            0,
        ),
        move |_runtime, services, _host| {
            services.insert::<dyn CatalogReader>(hub as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(scripted as Arc<dyn MarketDataSource>);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("1,362.50"))
    });
    harness.pump_until_idle(60);
    assert_eq!(
        *seen_timeframes.lock().unwrap(),
        vec![StatisticsTimeFrame::Minute5]
    );

    harness.click_a11y(accesskit::Role::Button, "Refresh statistics now");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("2,862.50"))
    });
    harness.pump_until_idle(60);
    assert!(call_counter.load(Ordering::Acquire) >= 2);

    harness.click_a11y(accesskit::Role::ComboBox, "Statistics interval");
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    assert_no_visible_text_overlap(harness.window());

    click_exact_option(&mut harness, "1h");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("4,362.50"))
    });
    harness.pump_until_idle(60);

    assert!(
        seen_timeframes
            .lock()
            .unwrap()
            .contains(&StatisticsTimeFrame::Hour1)
    );
    let saved_doc = harness
        .spy
        .last_saved_document()
        .expect("saved doc after timeframe select");
    assert_eq!(
        extract_first_tab_config(&saved_doc).timeframe,
        StatisticsTimeFrame::Hour1
    );

    fail_next.store(true, Ordering::Release);
    harness.click_a11y(accesskit::Role::Button, "Refresh statistics now");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    harness.pump_until_idle(30);

    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("4,362.50"))
            && !h.visible_texts().iter().any(|t| t.contains("Retry"))
    });

    return_empty.store(true, Ordering::Release);
    harness.click_a11y(accesskit::Role::Button, "Refresh statistics now");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(30);
}

#[test]
fn waiting_select_instrument_and_unloaded_market_recovery() {
    let mut select_harness = WidgetTestHarness::for_widget::<TakerVolumeWidget>(
        InstrumentTabsConfig::from_tabs(
            vec![tab_entry(None, &PerpetualStatisticsTabConfig::default())],
            0,
        ),
        |_runtime, _services, _host| {},
    );
    select_harness.pump_frames(2, 16.6);
    assert_contains_text(select_harness.window(), "Select instrument");
    assert_not_contains_text(select_harness.window(), "<p");
    select_harness.set_language(Locale::ZhCn);
    assert_contains_text(select_harness.window(), "选择标的");
    select_harness.set_language(Locale::En);
    assert_no_visible_text_overlap(select_harness.window());
    select_harness.click_a11y(accesskit::Role::Button, "Add instrument tab");
    select_harness.pump_frames(2, 16.6);
    assert!(select_harness.spy.picker_requests().is_empty());
    select_harness.click_a11y(accesskit::Role::Button, "Select instrument");
    select_harness.pump_frames(2, 16.6);
    let picker_reqs = select_harness.spy.picker_requests();
    assert_eq!(picker_reqs.len(), 1);
    assert_eq!(
        picker_reqs[0].capability,
        InstrumentCapabilitySpec::new(CapabilityId::TakerVolume)
            .with_kind_filter(InstrumentKindFilter::PerpetualOnly)
    );
    select_harness.pump_until_idle(30);

    let route = binance_perp_route();
    let btc = perp_listing(&route, "BTC", "USDT", "BTCUSDT");
    let btc_key = btc.key.clone();
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let hub = Arc::new(FakeMarketHub::new());
    hub.state
        .write()
        .taker_volume
        .insert(btc_key, Ok(sample_taker_volume(300.0, 250.0)));

    let hub_for_setup = Arc::clone(&hub);
    let mut harness = WidgetTestHarness::for_widget::<TakerVolumeWidget>(
        InstrumentTabsConfig::from_tabs(
            vec![tab_entry(
                Some(btc_sel),
                &PerpetualStatisticsTabConfig::default(),
            )],
            0,
        ),
        move |_runtime, services, _host| {
            services
                .insert::<dyn CatalogReader>(Arc::clone(&hub_for_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(hub_for_setup as Arc<dyn MarketDataSource>);
        },
    );

    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Market participant");
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(30);

    hub.set_catalog(vec![binance_perp_scope()], vec![btc]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Buy Volume"))
    });
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(60);
}

#[test]
fn multi_tab_warm_cache_workspace_restore_follow_sync_and_spot_rejection() {
    let perp_route = binance_perp_route();
    let spot_route = binance_spot_route();
    let btc_perp = perp_listing(&perp_route, "BTC", "USDT", "BTCUSDT");
    let eth_perp = perp_listing(&perp_route, "ETH", "USDT", "ETHUSDT");
    let btc_spot = spot_listing(&spot_route, "BTC", "USDT", "BTCUSDT");

    let btc_perp_key = btc_perp.key.clone();
    let eth_perp_key = eth_perp.key.clone();
    let btc_spot_key = btc_spot.key.clone();

    let btc_perp_sel = InstrumentSelection {
        listing: btc_perp_key.clone(),
    };
    let eth_perp_sel = InstrumentSelection {
        listing: eth_perp_key.clone(),
    };
    let btc_spot_sel = InstrumentSelection {
        listing: btc_spot_key,
    };

    let block_btc = Arc::new(AtomicBool::new(false));
    let hub = Arc::new(FakeMarketHub::new());
    hub.set_catalog(
        vec![binance_perp_scope(), binance_spot_scope()],
        vec![btc_perp, eth_perp, btc_spot],
    );
    {
        let mut st = hub.state.write();
        st.taker_volume
            .insert(btc_perp_key.clone(), Ok(sample_taker_volume(400.0, 320.0)));
        st.taker_volume.insert(
            eth_perp_key.clone(),
            Ok(sample_taker_volume(9_100.0, 7_400.0)),
        );
    }

    let scripted = {
        let btc_perp_key = btc_perp_key.clone();
        let eth_perp_key = eth_perp_key.clone();
        let block_btc = Arc::clone(&block_btc);
        Arc::new(ScriptedMarketSource {
            inner: Arc::clone(&hub),
            on_open_interest: Some(Arc::new(move |query| {
                if query.listing == btc_perp_key {
                    if block_btc.load(Ordering::Acquire) {
                        return Err(MarketError::InvalidRequest {
                            reason: SmolStr::new_static("gated"),
                        });
                    }
                    Ok(sample_open_interest(1_100.0, 44_000_000.0))
                } else if query.listing == eth_perp_key {
                    Ok(sample_open_interest(8_200.0, 24_000_000.0))
                } else {
                    panic!("unexpected listing: {:?}", query.listing);
                }
            })),
        })
    };

    let btc_tab_id = TabId::generate();
    let eth_tab_id = TabId::generate();
    let initial_cfg = InstrumentTabsConfig::from_tabs(
        vec![
            InstrumentTabEntry {
                id: btc_tab_id.clone(),
                selection: Some(btc_perp_sel),
                pinned: true,
                config: PerpetualStatisticsTabConfig::default(),
            },
            InstrumentTabEntry {
                id: eth_tab_id.clone(),
                selection: Some(eth_perp_sel.clone()),
                pinned: true,
                config: PerpetualStatisticsTabConfig::default(),
            },
        ],
        0,
    );

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<OpenInterestWidget>()
        .expect("register open_interest");
    registry
        .register_widget::<TakerVolumeWidget>()
        .expect("register taker_volume");
    registry
        .register_widget::<SpotPublisherWidget>()
        .expect("register spot publisher");

    let primary_pane_id = PaneId::generate();
    let ws1_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws1_id.clone(),
            name: SmolStr::new_static("Perpetuals"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: primary_pane_id.clone(),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.open_interest"),
                        config: Some(VersionedWidgetConfig::encode(&initial_cfg).unwrap()),
                    },
                    follow_group: Some(FollowGroup::GROUP_1),
                },
            },
        }],
        widget_defaults: Default::default(),
    };

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_runtime, services, _host| {
            services.insert::<dyn CatalogReader>(hub as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(scripted as Arc<dyn MarketDataSource>);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("1,462.50"))
    });
    harness.pump_until_idle(60);

    let (follower_pane_id, spot_pane_id) = {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut env = StageEnv::new(window, reactive, &harness.registry, &harness.host);
        let follower = harness
            .manager
            .split_pane(
                &primary_pane_id,
                SplitOrientation::Horizontal,
                SplitPlacement::After,
                &mut env,
            )
            .expect("split follower pane");
        assert!(harness.manager.set_pane_widget(
            &follower,
            &WidgetId::new_static("kytrix.taker_volume"),
            env.window,
            env.reactive,
            env.registry,
            env.host,
        ));
        assert!(harness.manager.stage_mut().set_pane_follow_group(
            &follower,
            Some(FollowGroup::GROUP_1),
            env.window,
            env.reactive,
            env.host,
        ));

        let spot_pane = harness
            .manager
            .split_pane(
                &follower,
                SplitOrientation::Vertical,
                SplitPlacement::After,
                &mut env,
            )
            .expect("split spot publisher pane");
        assert!(harness.manager.set_pane_widget(
            &spot_pane,
            &WidgetId::new_static("kytrix.test.spot_publisher"),
            env.window,
            env.reactive,
            env.registry,
            env.host,
        ));
        assert!(harness.manager.stage_mut().set_pane_follow_group(
            &spot_pane,
            Some(FollowGroup::GROUP_1),
            env.window,
            env.reactive,
            env.host,
        ));
        (follower, spot_pane)
    };
    harness.pump_frames(3, 16.6);

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert_eq!(
            harness.manager.stage_mut().with_pane_widget(
                &primary_pane_id,
                window,
                reactive,
                &harness.host,
                |any, ctx| {
                    any.downcast_mut::<OpenInterestWidget>()
                        .expect("oi")
                        .activate_tab_by_id(&eth_tab_id, ctx)
                },
            ),
            Some(true)
        );
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("8,562.50"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Buy Volume (ETH)"))
    });
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<TakerVolumeWidget>(&follower_pane_id)
            .expect("follower")
            .tabs()
            .active_selection(),
        Some(eth_perp_sel.clone())
    );

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(
            harness
                .manager
                .stage_mut()
                .with_pane_widget(
                    &spot_pane_id,
                    window,
                    reactive,
                    &harness.host,
                    |any, ctx| {
                        any.downcast_mut::<SpotPublisherWidget>()
                            .expect("spot")
                            .add_tab(Some(btc_spot_sel.clone()), true, ctx)
                    },
                )
                .is_some()
        );
    }
    harness.pump_frames(3, 16.6);

    {
        let primary_tabs = harness
            .manager
            .stage()
            .pane_widget_ref::<OpenInterestWidget>(&primary_pane_id)
            .expect("primary")
            .tabs();
        assert!(
            !primary_tabs
                .tabs()
                .iter()
                .any(|t| t.selection.as_ref() == Some(&btc_spot_sel)),
            "OpenInterestWidget must strictly reject Spot Follow broadcasts"
        );
        assert_eq!(primary_tabs.active_selection(), Some(eth_perp_sel.clone()));
    }

    {
        let follower_tabs = harness
            .manager
            .stage()
            .pane_widget_ref::<TakerVolumeWidget>(&follower_pane_id)
            .expect("follower")
            .tabs();
        assert!(
            !follower_tabs
                .tabs()
                .iter()
                .any(|t| t.selection.as_ref() == Some(&btc_spot_sel)),
            "TakerVolumeWidget must strictly reject Spot Follow broadcasts"
        );
        assert_eq!(follower_tabs.active_selection(), Some(eth_perp_sel.clone()));
    }

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert_eq!(
            harness.manager.stage_mut().with_pane_widget(
                &primary_pane_id,
                window,
                reactive,
                &harness.host,
                |any, ctx| {
                    any.downcast_mut::<OpenInterestWidget>()
                        .expect("oi")
                        .replace_tab_selection(&eth_tab_id, btc_spot_sel, true, ctx)
                },
            ),
            Some(false),
            "replace_tab_selection must reject Spot instrument"
        );
    }

    block_btc.store(true, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert_eq!(
            harness.manager.stage_mut().with_pane_widget(
                &primary_pane_id,
                window,
                reactive,
                &harness.host,
                |any, ctx| {
                    any.downcast_mut::<OpenInterestWidget>()
                        .expect("oi")
                        .activate_tab_by_id(&btc_tab_id, ctx)
                },
            ),
            Some(true)
        );
    }
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "1,462.50");

    let _ws2_id = {
        let (window, reactive) = harness
            .headless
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
    assert_not_contains_text(harness.window(), "Amount (BTC)");

    {
        let (window, reactive) = harness
            .headless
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
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "1,462.50");

    block_btc.store(false, Ordering::Release);
    harness.pump_until_idle(60);

    let final_labels = harness
        .manager
        .stage()
        .pane_widget_ref::<OpenInterestWidget>(&primary_pane_id)
        .expect("oi")
        .tab_labels(&harness.host);
    for label in &final_labels {
        assert!(
            !label.contains('·'),
            "perpetual statistics tab label must not include timeframe suffix: {label}",
        );
    }
    assert_no_visible_text_overlap(harness.window());
}
