use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use accesskit::Role;
use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::{DataStream, StreamCloseReason, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{
        CatalogSnapshot, Instrument, InstrumentSelection, ListingInfo, ListingKey, ListingStatus,
        QuantityKind,
    },
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, StatsQuery, TakerVolumePoint,
        Ticker, TimeFrame, TradeSide,
    },
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries,
    },
    venue::{
        BINANCE_SPOT, CapabilityId, CapabilitySet, OKX_SWAP, POLYMARKET_PREDICT, ScopeDescriptor,
        VenueId, VenueMask, VenueRoute,
    },
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    chart::ChartLayer,
    event::Modifiers,
    headless::HeadlessBackend,
    math::{CornerRadii, LogicalRect, LogicalSize, ScaleFactor, px},
    text::shaper::TextAlign,
    theme::MarketColorScheme,
};
use widget::{
    contract::Widget,
    headless::{
        assertions::{
            assert_contains_text, assert_has_a11y_role, assert_no_visible_text_overlap,
            assert_not_blank, assert_not_contains_text, assert_region_changed,
            assert_region_non_uniform, find_node_by_a11y, find_node_by_text,
        },
        harness::WidgetHarness,
    },
    instrument_tabs::{InstrumentTabEntry, InstrumentTabsConfig},
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::{ServiceMap, VenueHostRequest},
    status::ACTION_SELECT_INSTRUMENT,
};
use widget_market_trades::{
    config::{MarketTradesDisplayMode, MarketTradesTabConfig, MinNotionalFilter},
    engine::StreamLane,
    stream::INITIAL_HISTORY_LIMIT,
    widget::MarketTradesWidget,
};

type TradesFn =
    Box<dyn Fn(ListingKey, usize) -> Result<Vec<MarketTrade>, MarketError> + Send + Sync>;
type SubscribeTradesFn =
    Box<dyn Fn(ListingKey) -> Result<DataStream<MarketTrade>, MarketError> + Send + Sync>;

struct MockTradeHub {
    inner: InMemoryMarketHub,
    on_trades: Mutex<Option<TradesFn>>,
    on_subscribe_trades: Mutex<Option<SubscribeTradesFn>>,
}

impl MockTradeHub {
    fn new() -> Self {
        Self {
            inner: InMemoryMarketHub::new(),
            on_trades: Mutex::new(None),
            on_subscribe_trades: Mutex::new(None),
        }
    }

    fn set_catalog(&self, scopes: Vec<ScopeDescriptor>, listings: Vec<ListingInfo>) -> u64 {
        self.inner.set_catalog(scopes, listings)
    }

    fn set_on_trades<F>(&self, f: F)
    where
        F: Fn(ListingKey, usize) -> Result<Vec<MarketTrade>, MarketError> + Send + Sync + 'static,
    {
        *self.on_trades.lock() = Some(Box::new(f));
    }

    fn set_on_subscribe_trades<F>(&self, f: F)
    where
        F: Fn(ListingKey) -> Result<DataStream<MarketTrade>, MarketError> + Send + Sync + 'static,
    {
        *self.on_subscribe_trades.lock() = Some(Box::new(f));
    }
}

impl CatalogReader for MockTradeHub {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.inner.snapshot()
    }

    fn subscribe_generation(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.subscribe_generation()
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        self.inner.supported_timeframes(route)
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        self.inner.supported_adjustments(route)
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        self.inner.order_book_depth(route)
    }
}

impl MarketDataSource for MockTradeHub {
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
        let guard = self.on_trades.lock();
        if let Some(f) = guard.as_ref() {
            let res = f(listing, limit);
            return Box::pin(async move { res });
        }
        drop(guard);
        self.inner.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        let guard = self.on_subscribe_trades.lock();
        if let Some(f) = guard.as_ref() {
            let res = f(listing);
            return Box::pin(async move { res });
        }
        drop(guard);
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

fn dec(raw: &str) -> Decimal {
    parse_decimal(raw).expect("valid decimal")
}

fn spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT)
}

fn spot_scope(route: &VenueRoute) -> ScopeDescriptor {
    ScopeDescriptor {
        route: route.clone(),
        capabilities: CapabilitySet::EMPTY
            .with(CapabilityId::Candlesticks)
            .with(CapabilityId::OrderBook)
            .with(CapabilityId::MarketTrade)
            .with(CapabilityId::Tickers)
            .with(CapabilityId::AllTickers),
        has_catalog: true,
    }
}

fn make_spot_listing(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    symbol: &str,
    price_tick: &str,
    qty_step: &str,
) -> (ListingKey, ListingInfo) {
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    let key = instrument.listing_key(route.clone());
    let info = ListingInfo {
        key: key.clone(),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: dec(price_tick),
        qty_step: dec(qty_step),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: spot_scope(route).capabilities,
    };
    (key, info)
}

fn make_trade(id: u64, price: &str, qty: &str, side: TradeSide, timestamp: i64) -> MarketTrade {
    MarketTrade {
        id,
        timestamp: UnixMillis::new(timestamp).expect("valid timestamp"),
        side,
        price: dec(price),
        quantity: dec(qty),
    }
}

fn register_hub(services: &ServiceMap, hub: &Arc<MockTradeHub>) {
    services.insert::<dyn MarketDataSource>(Arc::clone(hub) as Arc<dyn MarketDataSource>);
    services.insert::<dyn CatalogReader>(Arc::clone(hub) as Arc<dyn CatalogReader>);
}

fn tab_entry_with(
    selection: Option<InstrumentSelection>,
    config: MarketTradesTabConfig,
) -> InstrumentTabEntry<MarketTradesTabConfig> {
    InstrumentTabEntry {
        id: TabId::generate(),
        selection,
        pinned: true,
        config,
    }
}

fn tab_entry(selection: Option<InstrumentSelection>) -> InstrumentTabEntry<MarketTradesTabConfig> {
    tab_entry_with(selection, MarketTradesTabConfig::default())
}

fn build_sized_harness(
    hub: &Arc<MockTradeHub>,
    selection: Option<InstrumentSelection>,
    config: MarketTradesTabConfig,
    width: f32,
    height: f32,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<MarketTradesWidget>()
        .expect("register market_trade");
    let pane_id = PaneId::generate();
    let ws_id = WorkspaceId::generate();
    let tabs_cfg = InstrumentTabsConfig::from_tabs(vec![tab_entry_with(selection, config)], 0);
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("TradeTest"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: pane_id,
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.market_trades"),
                        config: Some(VersionedWidgetConfig::encode(&tabs_cfg).expect("encode")),
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };
    let hub_setup = Arc::clone(hub);
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(width), px(height)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| {
            register_hub(services, &hub_setup);
        },
    )
}

fn click_node_center(harness: &mut WidgetHarness, node: ui::tree::NodeId) {
    let rect = harness.rect_of(node);
    harness.click(
        rect.origin.x.value() + rect.size.width.value() * 0.5,
        rect.origin.y.value() + rect.size.height.value() * 0.5,
    );
}

fn drag_mt_scrollbar(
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
    let start = ui::math::LogicalPoint::new(px(cx), px(cy));
    let end = ui::math::LogicalPoint::new(px(cx), px(cy + dy));
    harness.headless.inject_input(
        harness.win,
        ui::event::InputKind::PointerMove {
            position: start,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    harness.headless.inject_input(
        harness.win,
        ui::event::InputKind::PointerDown {
            position: start,
            button: ui::event::PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(1, 16.6);
    harness.headless.inject_input(
        harness.win,
        ui::event::InputKind::PointerMove {
            position: end,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    harness.headless.inject_input(
        harness.win,
        ui::event::InputKind::PointerUp {
            position: end,
            button: ui::event::PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_until_idle(60);
}

#[test]
fn column_alignment_matches_headers_across_varying_widths_modes_and_dprs() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    hub.set_on_subscribe_trades(|_| {
        let (_prod, stream) = data_stream_channel(32);
        Ok(stream)
    });
    hub.set_on_trades(|_, _| {
        Ok(vec![
            make_trade(1, "1.20", "0.001", TradeSide::Buy, 1_700_000_001_000),
            make_trade(
                2,
                "123456.78",
                "98765.432",
                TradeSide::Sell,
                1_700_000_002_000,
            ),
            make_trade(3, "99.50", "12.500", TradeSide::Buy, 1_700_000_003_000),
            make_trade(4, "68123.45", "0.100", TradeSide::Sell, 1_700_000_004_000),
        ])
    });

    for dpr in [1.0_f32, 1.5, 2.0] {
        let mut harness = build_sized_harness(
            &hub,
            Some(btc_sel.clone()),
            MarketTradesTabConfig::default(),
            480.0,
            520.0,
        );
        harness.headless.resize_window(
            harness.win,
            LogicalSize::new(px(480.0), px(520.0)),
            ScaleFactor::new(dpr),
        );
        harness.pump_until(Duration::from_secs(3), |h| {
            h.visible_texts().iter().any(|t| t.contains("123456.78"))
        });
        harness.pump_until_idle(30);

        let (hdr_p, hdr_a, hdr_t, row_cells) = {
            let host = harness
                .manager
                .stage()
                .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
                .expect("host");
            let v = host;
            let (hp, ha, ht) = v.single_header_nodes();
            let cells: Vec<_> = (0..4)
                .map(|slot| {
                    v.lane_row_cells(StreamLane::Primary, slot)
                        .expect("row slot")
                })
                .collect();
            (hp, ha, ht, cells)
        };

        let hp_r = harness.rect_of(hdr_p);
        let ha_r = harness.rect_of(hdr_a);
        let ht_r = harness.rect_of(hdr_t);

        for (slot, (p_node, a_node, t_node)) in row_cells.into_iter().enumerate() {
            let pr = harness.rect_of(p_node);
            let ar = harness.rect_of(a_node);
            let tr = harness.rect_of(t_node);

            assert!(
                (pr.origin.x.value() - hp_r.origin.x.value()).abs() <= 0.5
                    && ((pr.origin.x.value() + pr.size.width.value())
                        - (hp_r.origin.x.value() + hp_r.size.width.value()))
                    .abs()
                        <= 0.5,
                "dpr={dpr} slot={slot} price column misaligned: row={pr:?} hdr={hp_r:?}"
            );
            assert!(
                (ar.origin.x.value() - ha_r.origin.x.value()).abs() <= 0.5
                    && ((ar.origin.x.value() + ar.size.width.value())
                        - (ha_r.origin.x.value() + ha_r.size.width.value()))
                    .abs()
                        <= 0.5,
                "dpr={dpr} slot={slot} amount column misaligned: row={ar:?} hdr={ha_r:?}"
            );
            assert!(
                (tr.origin.x.value() - ht_r.origin.x.value()).abs() <= 0.5
                    && ((tr.origin.x.value() + tr.size.width.value())
                        - (ht_r.origin.x.value() + ht_r.size.width.value()))
                    .abs()
                        <= 0.5,
                "dpr={dpr} slot={slot} time column misaligned: row={tr:?} hdr={ht_r:?}"
            );

            assert_eq!(
                harness
                    .window()
                    .text_content(p_node)
                    .and_then(|c| c.style_override.as_ref())
                    .map(|s| s.align),
                Some(TextAlign::Start)
            );
            assert_eq!(
                harness
                    .window()
                    .text_content(a_node)
                    .and_then(|c| c.style_override.as_ref())
                    .map(|s| s.align),
                Some(TextAlign::End)
            );
            assert_eq!(
                harness
                    .window()
                    .text_content(t_node)
                    .and_then(|c| c.style_override.as_ref())
                    .map(|s| s.align),
                Some(TextAlign::End)
            );
        }

        let split_btn = {
            let host = harness
                .manager
                .stage()
                .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
                .expect("host");
            host.mode_button_node(MarketTradesDisplayMode::Split)
        };
        click_node_center(&mut harness, split_btn);
        harness.pump_until_idle(30);

        let (buy_hdrs, sell_hdrs, buy_cells, sell_cells) = {
            let host = harness
                .manager
                .stage()
                .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
                .expect("host");
            let v = host;
            assert!(v.split_show_time());
            (
                v.split_header_nodes(true),
                v.split_header_nodes(false),
                (0..2)
                    .map(|i| v.lane_row_cells(StreamLane::SplitBuy, i).expect("buy slot"))
                    .collect::<Vec<_>>(),
                (0..2)
                    .map(|i| {
                        v.lane_row_cells(StreamLane::SplitSell, i)
                            .expect("sell slot")
                    })
                    .collect::<Vec<_>>(),
            )
        };

        for (hdrs, cells) in [(buy_hdrs, buy_cells), (sell_hdrs, sell_cells)] {
            let hr0 = harness.rect_of(hdrs.0);
            let hr1 = harness.rect_of(hdrs.1);
            let hr2 = harness.rect_of(hdrs.2);
            for (c0, c1, c2) in cells {
                let r0 = harness.rect_of(c0);
                let r1 = harness.rect_of(c1);
                let r2 = harness.rect_of(c2);
                assert!(
                    ((r0.origin.x.value() + r0.size.width.value())
                        - (hr0.origin.x.value() + hr0.size.width.value()))
                    .abs()
                        <= 0.5
                );
                assert!(
                    ((r1.origin.x.value() + r1.size.width.value())
                        - (hr1.origin.x.value() + hr1.size.width.value()))
                    .abs()
                        <= 0.5
                );
                assert!(
                    ((r2.origin.x.value() + r2.size.width.value())
                        - (hr2.origin.x.value() + hr2.size.width.value()))
                    .abs()
                        <= 0.5
                );
            }
        }
        assert_no_visible_text_overlap(harness.window());
    }
}

#[test]
fn history_fetch_live_ws_merge_dedup_newest_first_cap_and_wheel_scroll() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let live_tx_slot: Arc<Mutex<Option<StreamProducer<MarketTrade>>>> = Arc::new(Mutex::new(None));
    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);

    let sub_tx_slot = Arc::clone(&live_tx_slot);
    hub.set_on_subscribe_trades(move |_listing| {
        let (prod, stream) = data_stream_channel(64);
        let _ = prod.try_push(make_trade(
            200,
            "67999.99",
            "2.500",
            TradeSide::Buy,
            1_700_000_200_000,
        ));
        let _ = prod.try_push(make_trade(
            201,
            "68111.25",
            "1.250",
            TradeSide::Buy,
            1_700_000_201_000,
        ));
        *sub_tx_slot.lock() = Some(prod);
        Ok(stream)
    });

    hub.set_on_trades(move |_listing, limit| {
        assert_eq!(limit, INITIAL_HISTORY_LIMIT);
        let mut history = Vec::with_capacity(200);
        for i in 1..=200_u64 {
            let price = format!("{}.50", 67_000 + i);
            let side = if i.is_multiple_of(2) {
                TradeSide::Buy
            } else {
                TradeSide::Sell
            };
            history.push(make_trade(
                i,
                &price,
                "0.500",
                side,
                1_700_000_000_000 + (i as i64) * 1_000,
            ));
        }
        Ok(history)
    });

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<MarketTradesWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(vec![tab_entry(Some(btc_sel))], 0),
        move |_rt, services, _host| {
            register_hub(services, &hub_setup);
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
    assert!(top_node.y < second_node.y);

    assert_has_a11y_role(harness.window(), Role::Grid, "Recent market trades");
    assert_has_a11y_role(harness.window(), Role::Row, "row 0");
    assert_no_visible_text_overlap(harness.window());

    {
        let guard = live_tx_slot.lock();
        let prod = guard.as_ref().expect("subscription producer active");
        let _ = prod.try_push(make_trade(
            202,
            "68250.75",
            "3.333",
            TradeSide::Sell,
            1_700_000_202_500,
        ));
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68250.75"))
    });
    assert_contains_text(harness.window(), "3.333");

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
    assert_contains_text(harness.window(), "67001.50");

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
fn display_modes_split_responsive_time_and_side_filters() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    hub.set_on_subscribe_trades(|_| {
        let (_prod, stream) = data_stream_channel(32);
        Ok(stream)
    });
    hub.set_on_trades(|_, _| {
        Ok(vec![
            make_trade(1, "68100.11", "1.100", TradeSide::Buy, 1_700_000_001_234),
            make_trade(2, "68099.22", "2.200", TradeSide::Sell, 1_700_000_002_567),
            make_trade(3, "68105.33", "0.500", TradeSide::Buy, 1_700_000_003_890),
        ])
    });

    let mut narrow = build_sized_harness(
        &hub,
        Some(btc_sel.clone()),
        MarketTradesTabConfig {
            display_mode: MarketTradesDisplayMode::Split,
            ..Default::default()
        },
        360.0,
        480.0,
    );
    narrow.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68105.33"))
    });
    narrow.pump_until_idle(30);

    {
        let host = narrow
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&narrow.primary_pane)
            .expect("host");
        assert!(!host.split_show_time());
    }
    assert_contains_text(narrow.window(), "68105.33");
    assert_contains_text(narrow.window(), "68099.22");
    assert_not_contains_text(narrow.window(), "22:13:23");
    assert_no_visible_text_overlap(narrow.window());

    let mut wide = build_sized_harness(
        &hub,
        Some(btc_sel),
        MarketTradesTabConfig {
            display_mode: MarketTradesDisplayMode::Split,
            ..Default::default()
        },
        560.0,
        480.0,
    );
    wide.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68105.33"))
    });
    wide.pump_until_idle(30);

    {
        let host = wide
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&wide.primary_pane)
            .expect("host");
        assert!(host.split_show_time());
        let buy_p = host
            .lane_row_cells(StreamLane::SplitBuy, 0)
            .expect("buy slot 0")
            .0;
        let sell_p = host
            .lane_row_cells(StreamLane::SplitSell, 0)
            .expect("sell slot 0")
            .0;
        assert_eq!(
            wide.window().text_content(buy_p).map(|c| c.text.as_str()),
            Some("68105.33")
        );
        assert_eq!(
            wide.window().text_content(sell_p).map(|c| c.text.as_str()),
            Some("68099.22")
        );
    }
    assert_contains_text(wide.window(), "22:13:23");
    assert_no_visible_text_overlap(wide.window());

    let (seg_node, buys_btn, buys_glyph, sells_glyph) = {
        let host = wide
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&wide.primary_pane)
            .expect("host");
        (
            host.mode_segmented_node(),
            host.mode_button_node(MarketTradesDisplayMode::BuysOnly),
            host.mode_glyph_node(MarketTradesDisplayMode::BuysOnly),
            host.mode_glyph_node(MarketTradesDisplayMode::SellsOnly),
        )
    };
    let theme = wide.host.current_theme(wide.headless.reactive_mut());
    assert_eq!(
        wide.window().a11y_role(seg_node),
        Some(accesskit::Role::RadioGroup)
    );
    assert_eq!(wide.rect_of(seg_node).size.height, theme.chrome.control_xs);
    assert_eq!(
        wide.rect_of(buys_glyph).size,
        LogicalSize::new(px(16.0), px(16.0))
    );
    click_node_center(&mut wide, buys_btn);
    wide.pump_until_idle(40);
    let capsule = wide.window().first_child(seg_node).expect("capsule");
    assert_eq!(
        wide.window().visual_style(capsule).unwrap().background,
        theme.palette.control_hover
    );
    let buys_r = wide.window().node_screen_rect(buys_btn);
    assert_eq!(
        wide.window().node_motion(capsule).rect_override(),
        Some([
            buys_r.origin.x.0,
            buys_r.origin.y.0,
            buys_r.size.width.0,
            buys_r.size.height.0,
        ])
    );
    let ChartLayer::Bars(buys_bars) = &wide
        .window()
        .chart_content(buys_glyph)
        .expect("buys glyph chart")
        .layers[0]
    else {
        panic!("expected Bars layer");
    };
    assert_eq!(buys_bars.len(), 8);
    assert_eq!(
        buys_bars[0].body_color,
        theme.market_color(true).with_opacity(1.0)
    );
    let ChartLayer::Bars(sells_bars_inactive) = &wide
        .window()
        .chart_content(sells_glyph)
        .expect("sells glyph chart")
        .layers[0]
    else {
        panic!("expected Bars layer");
    };
    assert_eq!(
        sells_bars_inactive[0].body_color,
        theme.market_color(false).with_opacity(0.65)
    );
    assert_contains_text(wide.window(), "68105.33");
    assert_contains_text(wide.window(), "68100.11");
    assert_not_contains_text(wide.window(), "68099.22");

    let sells_btn = {
        let host = wide
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&wide.primary_pane)
            .expect("host");
        host.mode_button_node(MarketTradesDisplayMode::SellsOnly)
    };
    click_node_center(&mut wide, sells_btn);
    wide.pump_until_idle(40);
    let sells_r = wide.window().node_screen_rect(sells_btn);
    assert_eq!(
        wide.window().node_motion(capsule).rect_override(),
        Some([
            sells_r.origin.x.0,
            sells_r.origin.y.0,
            sells_r.size.width.0,
            sells_r.size.height.0,
        ])
    );
    assert_contains_text(wide.window(), "68099.22");
    assert_not_contains_text(wide.window(), "68105.33");
}

#[test]
fn aggregation_toggle_lossless_and_aggregate_before_filter() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    hub.set_on_subscribe_trades(|_| {
        let (_prod, stream) = data_stream_channel(32);
        Ok(stream)
    });
    hub.set_on_trades(|_, _| {
        let mut trades = Vec::new();
        for i in 1..=10_u64 {
            trades.push(make_trade(
                i,
                "1000.00",
                "2.000",
                TradeSide::Buy,
                1_700_000_000_000 + i as i64 * 15,
            ));
        }
        trades.push(make_trade(
            11,
            "1000.00",
            "1.500",
            TradeSide::Buy,
            1_700_000_001_000,
        ));
        Ok(trades)
    });

    let mut harness = build_sized_harness(
        &hub,
        Some(btc_sel),
        MarketTradesTabConfig {
            display_mode: MarketTradesDisplayMode::Unified,
            aggregate_trades: false,
            min_notional: MinNotionalFilter::N10K,
        },
        420.0,
        480.0,
    );
    harness.pump_frames(6, 16.6);
    assert_not_contains_text(harness.window(), "1000.00");

    let agg_btn = {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        host.agg_button_node()
    };
    click_node_center(&mut harness, agg_btn);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("20.000"))
    });
    assert_contains_text(harness.window(), "1000.00");
    assert_contains_text(harness.window(), "20.000");

    click_node_center(&mut harness, agg_btn);
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), "20.000");
}

#[test]
fn whale_detection_flash_shift_transfer_motion_only() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let live_tx_slot: Arc<Mutex<Option<StreamProducer<MarketTrade>>>> = Arc::new(Mutex::new(None));
    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);

    let sub_slot = Arc::clone(&live_tx_slot);
    hub.set_on_subscribe_trades(move |_| {
        let (prod, stream) = data_stream_channel(128);
        *sub_slot.lock() = Some(prod);
        Ok(stream)
    });
    hub.set_on_trades(|_, _| {
        let mut hist = Vec::with_capacity(20);
        for i in 1..=20_u64 {
            hist.push(make_trade(
                i,
                "68000.00",
                "1.000",
                if i.is_multiple_of(2) {
                    TradeSide::Buy
                } else {
                    TradeSide::Sell
                },
                1_700_000_000_000 + i as i64 * 100,
            ));
        }
        Ok(hist)
    });

    let mut harness = build_sized_harness(
        &hub,
        Some(btc_sel),
        MarketTradesTabConfig::default(),
        420.0,
        560.0,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68000.00"))
    });
    harness.pump_until_idle(60);

    {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        assert_eq!(
            host.flash_triggers_total(),
            0,
            "initial history load must never flash"
        );
    }

    {
        let guard = live_tx_slot.lock();
        let prod = guard.as_ref().expect("producer");
        let _ = prod.try_push(make_trade(
            101,
            "68010.00",
            "1.000",
            TradeSide::Buy,
            1_700_000_101_000,
        ));
        let _ = prod.try_push(make_trade(
            102,
            "68011.00",
            "25.000",
            TradeSide::Buy,
            1_700_000_102_000,
        ));
        let _ = prod.try_push(make_trade(
            103,
            "68012.00",
            "1.200",
            TradeSide::Sell,
            1_700_000_103_000,
        ));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68012.00"))
    });

    let (triggers_after_batch, slot0_flash, slot1_flash, whale_accent, normal_accent, normal_bar) = {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        let v = host;
        (
            v.flash_triggers_total(),
            v.lane_flash_node(StreamLane::Primary, 0).expect("f0"),
            v.lane_flash_node(StreamLane::Primary, 1).expect("f1"),
            v.lane_whale_accent_node(StreamLane::Primary, 1)
                .expect("w1"),
            v.lane_whale_accent_node(StreamLane::Primary, 0)
                .expect("w0"),
            v.lane_volume_bar_node(StreamLane::Primary, 0).expect("b0"),
        )
    };
    assert_eq!(triggers_after_batch, 3);
    assert!(harness.window().has_active_animations_for(slot0_flash));
    assert!(harness.window().has_active_animations_for(slot1_flash));

    let motion_frame = harness.pump_frame(16.6);
    assert!(motion_frame.did_render);
    assert!(motion_frame.motion_only_update);
    assert!(!motion_frame.did_paint);
    assert!(!motion_frame.did_layout);

    let whale_op = harness.window().node_motion(whale_accent).opacity;
    let normal_op = harness.window().node_motion(normal_accent).opacity;
    let normal_bar_w = harness
        .window()
        .node_motion(normal_bar)
        .rect_w
        .unwrap_or(0.0);
    assert!(
        whale_op.unwrap_or(0.0) > 0.5,
        "whale accent must be visible"
    );
    assert!(
        normal_op.unwrap_or(1.0) < 0.05,
        "normal trade must not show whale accent"
    );
    assert!(
        normal_bar_w > 5.0,
        "robust p95 cap must keep normal volume bar clearly visible despite whale ({normal_bar_w})"
    );

    {
        let guard = live_tx_slot.lock();
        let prod = guard.as_ref().expect("producer");
        let _ = prod.try_push(make_trade(
            104,
            "68015.00",
            "1.100",
            TradeSide::Buy,
            1_700_000_104_000,
        ));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68015.00"))
    });
    let slot2_flash = {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        host.lane_flash_node(StreamLane::Primary, 2).expect("f2")
    };
    assert!(
        harness.window().has_active_animations_for(slot2_flash),
        "shifted whale trade at slot 2 must carry TransferRemaining flash animation"
    );
}

#[test]
fn scroll_pause_anchoring_jump_pill_single_and_independent_split() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let live_tx_slot: Arc<Mutex<Option<StreamProducer<MarketTrade>>>> = Arc::new(Mutex::new(None));
    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);

    let sub_slot = Arc::clone(&live_tx_slot);
    hub.set_on_subscribe_trades(move |_| {
        let (prod, stream) = data_stream_channel(128);
        *sub_slot.lock() = Some(prod);
        Ok(stream)
    });
    hub.set_on_trades(|_, _| {
        let mut hist = Vec::with_capacity(80);
        for i in 1..=80_u64 {
            hist.push(make_trade(
                i,
                &format!("{}.00", 67_000 + i),
                "1.000",
                if i.is_multiple_of(2) {
                    TradeSide::Buy
                } else {
                    TradeSide::Sell
                },
                1_700_000_000_000 + i as i64 * 100,
            ));
        }
        Ok(hist)
    });

    let mut harness = build_sized_harness(
        &hub,
        Some(btc_sel),
        MarketTradesTabConfig::default(),
        460.0,
        420.0,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("67080.00"))
    });
    harness.pump_until_idle(60);

    let slot_rect = {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        harness.rect_of(host.lane_slot_node(StreamLane::Primary))
    };
    harness.wheel_px(
        slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5,
        slot_rect.origin.y.value() + slot_rect.size.height.value() * 0.5,
        0.0,
        240.0,
        Modifiers::empty(),
    );
    harness.pump_frames(3, 16.6);

    let (anchored_price, triggers_before) = {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        let v = host;
        assert!(v.scroll_state(StreamLane::Primary).is_paused());
        let p_node = v.lane_row_cells(StreamLane::Primary, 0).expect("slot 0").0;
        (
            harness
                .window()
                .text_content(p_node)
                .expect("price text")
                .text
                .clone(),
            v.flash_triggers_total(),
        )
    };

    {
        let guard = live_tx_slot.lock();
        let prod = guard.as_ref().expect("producer");
        for i in 1..=5_u64 {
            let _ = prod.try_push(make_trade(
                100 + i,
                &format!("{}.00", 68_000 + i),
                "1.500",
                TradeSide::Buy,
                1_700_000_100_000 + i as i64 * 100,
            ));
        }
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("+5"))
    });

    let jump_pill = {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        let v = host;
        let p_node = v.lane_row_cells(StreamLane::Primary, 0).expect("slot 0").0;
        let current_top = harness
            .window()
            .text_content(p_node)
            .expect("price text")
            .text
            .clone();
        assert_eq!(
            current_top, anchored_price,
            "paused viewport must stay anchored"
        );
        assert_eq!(
            v.flash_triggers_total(),
            triggers_before,
            "paused stream must not flash"
        );
        assert_eq!(v.scroll_state(StreamLane::Primary).missed_live_count, 5);
        v.lane_jump_pill_node(StreamLane::Primary)
    };
    assert_no_visible_text_overlap(harness.window());
    let jump_theme = harness.host.current_theme(harness.headless.reactive_mut());
    let jump_vis = harness
        .window()
        .visual_style(jump_pill)
        .expect("jump pill vis");
    assert_eq!(jump_vis.border.width, px(0.0));
    assert_eq!(
        jump_vis.corner_radius,
        CornerRadii::all(jump_theme.radius.base)
    );

    click_node_center(&mut harness, jump_pill);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68005.00"))
    });
    {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        assert!(!host.scroll_state(StreamLane::Primary).is_paused());
    }

    let split_btn = {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        host.mode_button_node(MarketTradesDisplayMode::Split)
    };
    click_node_center(&mut harness, split_btn);
    harness.pump_until_idle(30);

    let buy_slot_rect = {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        harness.rect_of(host.lane_slot_node(StreamLane::SplitBuy))
    };
    harness.wheel_px(
        buy_slot_rect.origin.x.value() + buy_slot_rect.size.width.value() * 0.5,
        buy_slot_rect.origin.y.value() + buy_slot_rect.size.height.value() * 0.5,
        0.0,
        240.0,
        Modifiers::empty(),
    );
    harness.pump_frames(3, 16.6);

    let buy_triggers_before = {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        assert!(host.scroll_state(StreamLane::SplitBuy).is_paused());
        assert!(!host.scroll_state(StreamLane::SplitSell).is_paused());
        host.flash_triggers_for(StreamLane::SplitBuy)
    };

    {
        let guard = live_tx_slot.lock();
        let prod = guard.as_ref().expect("producer");
        let _ = prod.try_push(make_trade(
            201,
            "68999.00",
            "1.000",
            TradeSide::Buy,
            1_700_000_201_000,
        ));
        let _ = prod.try_push(make_trade(
            202,
            "68888.00",
            "1.000",
            TradeSide::Sell,
            1_700_000_202_000,
        ));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68888.00"))
    });
    {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        let v = host;
        assert_eq!(v.scroll_state(StreamLane::SplitBuy).missed_live_count, 1);
        assert_eq!(
            v.flash_triggers_for(StreamLane::SplitBuy),
            buy_triggers_before
        );
        assert!(v.flash_triggers_for(StreamLane::SplitSell) >= 1);
        assert_not_contains_text(harness.window(), "68999.00");
        assert_contains_text(harness.window(), "68888.00");
    }
}

#[test]
fn hover_detail_card_displays_exact_trade_fields_whale_and_fills() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    hub.set_on_subscribe_trades(|_| {
        let (_prod, stream) = data_stream_channel(32);
        Ok(stream)
    });
    hub.set_on_trades(|_, _| {
        let mut trades = Vec::new();
        for i in 1..=16_u64 {
            trades.push(make_trade(
                i,
                "68000.00",
                "0.500",
                TradeSide::Sell,
                1_700_000_000_000 + i as i64 * 1_000,
            ));
        }
        for i in 1..=4_u64 {
            trades.push(make_trade(
                100 + i,
                "68500.00",
                "5.000",
                TradeSide::Buy,
                1_700_000_100_000 + i as i64 * 10,
            ));
        }
        Ok(trades)
    });

    let mut harness = build_sized_harness(
        &hub,
        Some(btc_sel),
        MarketTradesTabConfig {
            display_mode: MarketTradesDisplayMode::Split,
            aggregate_trades: true,
            min_notional: MinNotionalFilter::All,
        },
        360.0,
        480.0,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68500.00"))
    });
    harness.pump_until_idle(30);

    let buy_row0_rect = {
        let host = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host");
        let row0 = host
            .lane_row_node(StreamLane::SplitBuy, 0)
            .expect("buy row 0");
        harness.rect_of(row0)
    };
    harness.hover(
        buy_row0_rect.origin.x.value() + buy_row0_rect.size.width.value() * 0.5,
        buy_row0_rect.origin.y.value() + buy_row0_rect.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);

    let card_node = harness
        .manager
        .stage()
        .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
        .expect("host")
        .hover_card_node()
        .expect("hover card node");
    assert!(
        harness
            .window()
            .visual_style(card_node)
            .map_or(0.0, |v| v.opacity)
            > 0.5
    );
    assert_contains_text(harness.window(), "Taker Buy");
    assert_contains_text(harness.window(), "Large");
    assert_contains_text(harness.window(), "1370000.00");
    assert_contains_text(harness.window(), "22:15:00.040");
    assert_contains_text(harness.window(), "4 fills");
    assert_no_visible_text_overlap(harness.window());

    harness.hover(1.0, 1.0);
    harness.pump_frames(15, 16.6);
    assert!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("host")
            .hover_card_node()
            .is_none()
    );
    assert!(
        harness
            .window()
            .node_motion(card_node)
            .opacity
            .unwrap_or_else(|| {
                harness
                    .window()
                    .visual_style(card_node)
                    .map_or(0.0, |v| v.opacity)
            })
            < 0.1
    );
}

#[test]
fn buy_sell_coloring_market_scheme_pressure_timezone_and_locale_switching() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let live_tx_slot: Arc<Mutex<Option<StreamProducer<MarketTrade>>>> = Arc::new(Mutex::new(None));
    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);

    let sub_tx_slot = Arc::clone(&live_tx_slot);
    hub.set_on_subscribe_trades(move |_listing| {
        let (prod, stream) = data_stream_channel(64);
        *sub_tx_slot.lock() = Some(prod);
        Ok(stream)
    });

    hub.set_on_trades(move |_listing, _limit| {
        Ok(vec![
            make_trade(1, "100.10", "3.000", TradeSide::Buy, 1_700_000_000_456),
            make_trade(2, "99.90", "1.000", TradeSide::Sell, 1_700_000_000_123),
            make_trade(3, "98.50", "0.0001", TradeSide::Buy, i64::MAX),
        ])
    });

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_widget::<MarketTradesWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(vec![tab_entry(Some(btc_sel))], 0),
        move |_rt, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("100.10"))
    });

    assert_contains_text(harness.window(), "22:13:20.456");
    assert_contains_text(harness.window(), "22:13:20.123");
    assert_contains_text(harness.window(), "--:--:--.---");
    assert_contains_text(harness.window(), "75.0%");
    assert_contains_text(harness.window(), "25.0%");

    let intl_theme = harness.host.current_theme(harness.headless.reactive());
    let buy_node = find_node_by_text(harness.window(), "100.10").expect("buy price node");
    let sell_node = find_node_by_text(harness.window(), "99.90").expect("sell price node");
    let buy_color = harness
        .window()
        .text_content(buy_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("buy style")
        .color;
    let sell_color = harness
        .window()
        .text_content(sell_node.id)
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
    let asia_theme = harness.host.current_theme(harness.headless.reactive());
    let buy_asia_node = find_node_by_text(harness.window(), "100.10").expect("buy asia node");
    let sell_asia_node = find_node_by_text(harness.window(), "99.90").expect("sell asia node");
    let buy_asia_color = harness
        .window()
        .text_content(buy_asia_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("buy asia style")
        .color;
    let sell_asia_color = harness
        .window()
        .text_content(sell_asia_node.id)
        .and_then(|c| c.style_override.as_ref())
        .expect("sell asia style")
        .color;
    assert_eq!(buy_asia_color, asia_theme.palette.market_up);
    assert_eq!(sell_asia_color, asia_theme.palette.market_down);
    assert_eq!(buy_asia_color, sell_color);
    let unified_glyph = harness
        .manager
        .stage()
        .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
        .expect("host")
        .mode_glyph_node(MarketTradesDisplayMode::Unified);
    let ChartLayer::Bars(unified_asia_bars) = &harness
        .window()
        .chart_content(unified_glyph)
        .expect("unified asia glyph")
        .layers[0]
    else {
        panic!("expected Bars layer");
    };
    assert_eq!(
        unified_asia_bars[0].body_color,
        asia_theme.market_color(true).with_opacity(1.0)
    );
    assert_eq!(
        unified_asia_bars[2].body_color,
        asia_theme.market_color(false).with_opacity(1.0)
    );
    let after_scheme = harness.readback();
    let buy_rect = LogicalRect::new(
        px((buy_node.x - 4.0).max(0.0)),
        px((buy_node.y - 4.0).max(0.0)),
        px(buy_node.width + 8.0),
        px(buy_node.height + 8.0),
    );
    assert_region_changed(&before_scheme, &after_scheme, buy_rect, 0.05);

    let utc_plus_8 = UtcOffset::from_hms(8, 0, 0).expect("valid utc+8");
    harness.set_time_zone(utc_plus_8);
    assert_not_contains_text(harness.window(), "22:13:20.456");
    assert_contains_text(harness.window(), "06:13:20.456");
    assert_contains_text(harness.window(), "06:13:20.123");

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "价格（USDT）");
    assert_contains_text(harness.window(), "数量（BTC）");
    assert_contains_text(harness.window(), "时间");
    assert_contains_text(harness.window(), "聚合");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(Locale::En);
    assert_contains_text(harness.window(), "Price (USDT)");
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "Time");
    assert_contains_text(harness.window(), "Agg");

    harness.set_reduce_motion(true);
    {
        let guard = live_tx_slot.lock();
        let prod = guard.as_ref().expect("producer active");
        let _ = prod.try_push(make_trade(
            4,
            "101.25",
            "0.750",
            TradeSide::Buy,
            i64::MAX - 1,
        ));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("101.25"))
    });
    let next = harness.pump_frame(16.6);
    assert!(next.idle, "reduce_motion should settle immediately to idle");
}

#[test]
fn multi_tab_switching_warm_cache_restore_and_follow_group_sync() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (eth_key, eth_info) = make_spot_listing(&route, "ETH", "USDT", "ETHUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key.clone());
    let eth_sel = InstrumentSelection::new(eth_key.clone());

    let active_producers: Arc<Mutex<Vec<StreamProducer<MarketTrade>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let stall_btc_refresh = Arc::new(AtomicBool::new(false));
    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info, eth_info]);

    let producers_for_sub = Arc::clone(&active_producers);
    hub.set_on_subscribe_trades(move |_listing| {
        let (prod, stream) = data_stream_channel(64);
        producers_for_sub.lock().push(prod);
        Ok(stream)
    });

    let btc_for_exec = btc_key;
    let eth_for_exec = eth_key;
    let stall_flag = Arc::clone(&stall_btc_refresh);
    hub.set_on_trades(move |listing, _limit| {
        if listing == btc_for_exec {
            if stall_flag.load(Ordering::Acquire) {
                return Err(MarketError::Timeout);
            }
            Ok(vec![make_trade(
                10,
                "67500.00",
                "1.500",
                TradeSide::Buy,
                1_700_000_010_000,
            )])
        } else if listing == eth_for_exec {
            Ok(vec![make_trade(
                20,
                "3420.50",
                "8.250",
                TradeSide::Sell,
                1_700_000_020_000,
            )])
        } else {
            panic!("unexpected listing: {listing:?}");
        }
    });

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<MarketTradesWidget>()
        .expect("register widget");

    let tab_btc = tab_entry(Some(btc_sel.clone()));
    let tab_btc_id = tab_btc.id.clone();
    let tab_eth = tab_entry(Some(eth_sel.clone()));
    let tab_eth_id = tab_eth.id.clone();

    let cfg_a = InstrumentTabsConfig::from_tabs(vec![tab_btc, tab_eth], 0);
    let cfg_b = InstrumentTabsConfig::from_tabs(vec![tab_entry(Some(btc_sel))], 0);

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
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.market_trades"),
                            config: Some(VersionedWidgetConfig::encode(&cfg_a).expect("cfg_a")),
                        },
                        follow_group: Some(FollowGroup::GROUP_1),
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_b.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.market_trades"),
                            config: Some(VersionedWidgetConfig::encode(&cfg_b).expect("cfg_b")),
                        },
                        follow_group: Some(FollowGroup::GROUP_1),
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| {
            register_hub(services, &hub_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("67500.00"))
    });
    assert_contains_text(harness.window(), "Amount (BTC)");

    let initial_producer_count = active_producers.lock().len();
    assert!(initial_producer_count >= 2);

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert_eq!(
            harness.manager.stage_mut().with_pane_widget(
                &pane_a,
                window,
                reactive,
                &harness.host,
                |any, ctx| {
                    any.downcast_mut::<MarketTradesWidget>()
                        .expect("mt")
                        .activate_tab_by_id(&tab_eth_id, ctx)
                },
            ),
            Some(true)
        );
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("3420.50"))
    });
    assert_contains_text(harness.window(), "Amount (ETH)");

    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&pane_b)
            .expect("pane b")
            .tabs()
            .active_selection(),
        Some(eth_sel)
    );

    stall_btc_refresh.store(true, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert_eq!(
            harness.manager.stage_mut().with_pane_widget(
                &pane_a,
                window,
                reactive,
                &harness.host,
                |any, ctx| {
                    any.downcast_mut::<MarketTradesWidget>()
                        .expect("mt")
                        .activate_tab_by_id(&tab_btc_id, ctx)
                },
            ),
            Some(true)
        );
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
    while active_producers.lock().iter().any(|p| !p.is_closed())
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        active_producers
            .lock()
            .iter()
            .all(StreamProducer::is_closed)
    );

    stall_btc_refresh.store(true, Ordering::Release);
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
    harness
        .headless
        .step_window(harness.win, 16.6)
        .expect("warm frame 1");
    assert_contains_text(harness.window(), "67500.00");

    let poly_sel = InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "poly-outcome-1",
    ));
    let tabs_before = harness
        .manager
        .stage()
        .pane_widget_ref::<MarketTradesWidget>(&pane_a)
        .expect("pane a")
        .tabs()
        .config();
    {
        let (window, reactive) = harness
            .headless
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
        .pane_widget_ref::<MarketTradesWidget>(&pane_a)
        .expect("pane a")
        .tabs()
        .config();
    assert_eq!(tabs_before, tabs_after);

    let settled = harness.pump_until_idle(60);
    assert!(settled.idle);
}

#[test]
fn empty_unloaded_no_selection_gap_resync_and_error_retry_recovery() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let unloaded_hub = Arc::new(MockTradeHub::new());
    let unloaded_hub_setup = Arc::clone(&unloaded_hub);

    let mut unloaded_harness = WidgetHarness::for_widget::<MarketTradesWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(vec![tab_entry(None)], 0),
        move |_rt, services, _host| {
            register_hub(services, &unloaded_hub_setup);
        },
    );

    assert_contains_text(
        unloaded_harness.window(),
        "Select an instrument to view market trades",
    );
    assert_contains_text(unloaded_harness.window(), "Select instrument");
    assert_no_visible_text_overlap(unloaded_harness.window());

    unloaded_hub.set_catalog(vec![spot_scope(&route)], vec![btc_info.clone()]);
    unloaded_harness.bump_catalog();
    unloaded_harness.pump_frame(16.6);

    assert_contains_text(
        unloaded_harness.window(),
        "Select an instrument to view market trades",
    );
    assert_eq!(
        unloaded_harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&unloaded_harness.primary_pane)
            .expect("market trades widget")
            .tab_labels(&unloaded_harness.host),
        vec![SmolStr::new_static("New tab")]
    );
    assert_not_contains_text(unloaded_harness.window(), "widget.tab.new");
    unloaded_harness.set_language(Locale::ZhCn);
    assert_contains_text(unloaded_harness.window(), "请选择标的以查看实时成交");
    assert_eq!(
        unloaded_harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&unloaded_harness.primary_pane)
            .expect("market trades widget")
            .tab_labels(&unloaded_harness.host),
        vec![SmolStr::new_static("新标签页")]
    );
    assert_not_contains_text(unloaded_harness.window(), "widget.tab.new");
    let idle = unloaded_harness.pump_until_idle(30);
    assert!(idle.idle);

    let fail_mode = Arc::new(AtomicUsize::new(0));
    let live_tx_slot: Arc<Mutex<Option<StreamProducer<MarketTrade>>>> = Arc::new(Mutex::new(None));
    let retry_hub = Arc::new(MockTradeHub::new());
    retry_hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);

    let sub_tx_slot = Arc::clone(&live_tx_slot);
    retry_hub.set_on_subscribe_trades(move |_listing| {
        let (prod, stream) = data_stream_channel(64);
        *sub_tx_slot.lock() = Some(prod);
        Ok(stream)
    });

    let exec_mode = Arc::clone(&fail_mode);
    retry_hub.set_on_trades(
        move |_listing, _limit| match exec_mode.load(Ordering::Acquire) {
            0 => Err(MarketError::Network {
                reason: SmolStr::new_static("connection reset"),
                retryable: true,
            }),
            1 => Ok(Vec::new()),
            2 => Ok(vec![make_trade(
                55,
                "69000.25",
                "0.420",
                TradeSide::Buy,
                1_700_000_055_000,
            )]),
            _ => Ok(vec![make_trade(
                88,
                "70500.00",
                "2.000",
                TradeSide::Buy,
                1_700_000_088_000,
            )]),
        },
    );

    let retry_hub_setup = Arc::clone(&retry_hub);
    let mut harness = WidgetHarness::for_widget::<MarketTradesWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(vec![tab_entry(Some(btc_sel))], 0),
        move |_rt, services, _host| {
            register_hub(services, &retry_hub_setup);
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
    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "暂无数据");
    harness.set_language(Locale::En);

    {
        let guard = live_tx_slot.lock();
        let prod = guard.as_ref().expect("producer");
        let _ = prod.try_push(make_trade(
            56,
            "69123.45",
            "1.111",
            TradeSide::Sell,
            1_700_000_056_000,
        ));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("69123.45"))
    });
    assert_contains_text(harness.window(), "1.111");

    fail_mode.store(3, Ordering::Release);
    {
        let guard = live_tx_slot.lock();
        let prod = guard.as_ref().expect("producer");
        prod.mark_gap();
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("70500.00"))
    });

    {
        let prod = live_tx_slot.lock().take().expect("producer");
        prod.close(StreamCloseReason::Disconnected);
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(harness.window(), "70500.00");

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

#[test]
fn floating_scrollbar_drag_split_hiding_and_jump_pill_coexistence() {
    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    hub.set_on_subscribe_trades(|_| {
        let (_prod, stream) = data_stream_channel(64);
        Ok(stream)
    });
    hub.set_on_trades(|_, _| {
        let mut hist = Vec::with_capacity(80);
        for i in 1..=80_u64 {
            let price = format!("{:.2}", 68000.0 + i as f64);
            hist.push(make_trade(
                i,
                &price,
                "1.000",
                if i.is_multiple_of(2) {
                    TradeSide::Buy
                } else {
                    TradeSide::Sell
                },
                1_700_000_000_000 + i as i64 * 100,
            ));
        }
        Ok(hist)
    });

    let mut harness = build_sized_harness(
        &hub,
        Some(btc_sel),
        MarketTradesTabConfig::default(),
        420.0,
        420.0,
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68080.00"))
    });
    harness.pump_until_idle(60);

    let (primary_sb, split_buy_sb, split_sell_sb, split_btn) = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("mt");
        (
            w.lane_scrollbar(StreamLane::Primary).clone(),
            w.lane_scrollbar(StreamLane::SplitBuy).clone(),
            w.lane_scrollbar(StreamLane::SplitSell).clone(),
            w.mode_button_node(MarketTradesDisplayMode::Split),
        )
    };
    assert!(primary_sb.is_visible());
    assert!(!split_buy_sb.is_visible());
    assert!(!split_sell_sb.is_visible());

    drag_mt_scrollbar(&mut harness, &primary_sb, 500.0);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("mt");
        assert!(w.scroll_state(StreamLane::Primary).offset > 0);
    }
    assert_contains_text(harness.window(), "68001.00");

    let jump_pill = harness
        .manager
        .stage()
        .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
        .expect("mt")
        .lane_jump_pill_node(StreamLane::Primary);
    harness.click_node(jump_pill);
    harness.pump_until_idle(80);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("mt");
        assert_eq!(w.scroll_state(StreamLane::Primary).offset, 0);
    }

    harness.click_node(split_btn);
    harness.pump_until_idle(60);
    assert!(!primary_sb.is_visible());
    assert!(split_buy_sb.is_visible());
    assert!(split_sell_sb.is_visible());

    drag_mt_scrollbar(&mut harness, &split_buy_sb, 500.0);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&harness.primary_pane)
            .expect("mt");
        assert!(w.scroll_state(StreamLane::SplitBuy).offset > 0);
        assert_eq!(w.scroll_state(StreamLane::SplitSell).offset, 0);
    }
}

#[test]
fn empty_zero_venues_disconnect_preserves_selection_stops_streams_and_reconnect_resumes() {
    let empty_hub = Arc::new(MockTradeHub::new());
    let empty_hub_setup = Arc::clone(&empty_hub);
    let mut empty_h = WidgetHarness::for_widget::<MarketTradesWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(vec![tab_entry(None)], 0),
        move |_rt, services, _host| register_hub(services, &empty_hub_setup),
    );
    empty_h.pump_frames(2, 16.6);
    assert_contains_text(empty_h.window(), "Select instrument");
    assert_eq!(
        empty_h
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&empty_h.primary_pane)
            .expect("mt")
            .referenced_venues(),
        VenueMask::EMPTY
    );
    empty_h.click_a11y(Role::Button, "Select instrument");
    empty_h.pump_frames(2, 16.6);
    assert_eq!(empty_h.spy.picker_requests().len(), 1);
    let primary = empty_h.primary_pane.clone();
    empty_h.trigger_surface_action(&primary, ACTION_SELECT_INSTRUMENT);
    assert_eq!(empty_h.spy.picker_requests().len(), 2);

    let route = spot_route();
    let (btc_key, btc_info) = make_spot_listing(&route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let btc_sel = InstrumentSelection::new(btc_key);

    let hub = Arc::new(MockTradeHub::new());
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info.clone()]);
    let live_tx_slot: Arc<Mutex<Option<StreamProducer<MarketTrade>>>> = Arc::new(Mutex::new(None));
    let sub_tx_slot = Arc::clone(&live_tx_slot);
    hub.set_on_subscribe_trades(move |_listing| {
        let (prod, stream) = data_stream_channel(64);
        *sub_tx_slot.lock() = Some(prod);
        Ok(stream)
    });
    hub.set_on_trades(|_, _| {
        Ok(vec![make_trade(
            10,
            "68999.50",
            "1.250",
            TradeSide::Buy,
            1_700_000_010_000,
        )])
    });

    let hub_setup = Arc::clone(&hub);
    let mut h = WidgetHarness::for_widget::<MarketTradesWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(vec![tab_entry(Some(btc_sel.clone()))], 0),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    h.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("68999.50"))
    });
    assert_eq!(
        h.manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&h.primary_pane)
            .expect("mt")
            .referenced_venues(),
        VenueMask::single(VenueId::Binance)
    );

    hub.set_catalog(Vec::new(), Vec::new());
    h.bump_catalog();
    h.set_venue_state(VenueId::Binance, VenueLoadState::Unloaded);
    h.pump_frames(4, 16.6);

    assert_contains_text(h.window(), "Binance Disconnected");
    assert_contains_text(h.window(), "Connect Binance");
    assert_contains_text(h.window(), "Switch Instrument");
    {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&h.primary_pane)
            .expect("mt");
        assert_eq!(w.active_selection(), Some(btc_sel.clone()));
        assert_eq!(w.tabs().config().tabs.len(), 1);
        assert_eq!(w.tabs().config().tabs[0].selection, Some(btc_sel.clone()));
        assert_eq!(w.referenced_venues(), VenueMask::single(VenueId::Binance));
    }
    h.pump_until(Duration::from_secs(2), |_| {
        live_tx_slot.lock().as_ref().is_some_and(|p| p.is_closed())
    });

    h.click_a11y(Role::Button, "Connect Binance");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Binance)]
    );

    h.set_venue_state(VenueId::Binance, VenueLoadState::Loading);
    assert_contains_text(h.window(), "Connecting Binance...");

    h.set_venue_state(
        VenueId::Binance,
        VenueLoadState::Failed(MarketError::Timeout),
    );
    assert_contains_text(h.window(), "Retry");
    h.click_a11y(Role::Button, "Retry");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests(),
        vec![
            VenueHostRequest::Connect(VenueId::Binance),
            VenueHostRequest::Connect(VenueId::Binance),
        ]
    );

    h.set_venue_needs_credentials(VenueId::Binance, true);
    assert_contains_text(h.window(), "Configure Credentials");
    h.click_a11y(Role::Button, "Configure Credentials");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests().last(),
        Some(&VenueHostRequest::ConfigureCredentials(VenueId::Binance))
    );

    h.click_a11y(Role::Button, "Switch Instrument");
    h.pump_frames(2, 16.6);
    assert_eq!(h.spy.picker_requests().len(), 1);

    h.set_venue_needs_credentials(VenueId::Binance, false);
    hub.set_catalog(vec![spot_scope(&route)], vec![btc_info]);
    h.bump_catalog();
    h.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("68999.50"))
    });
    assert_not_contains_text(h.window(), "Binance Disconnected");
    assert_eq!(
        h.manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&h.primary_pane)
            .expect("mt")
            .active_selection(),
        Some(btc_sel)
    );
}

#[test]
fn rapid_inmemory_connect_disconnect_credentials_reconnect_preserves_multitab_config() {
    let bin_route = spot_route();
    let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let (btc_key, btc_info) =
        make_spot_listing(&bin_route, "BTC", "USDT", "BTCUSDT", "0.01", "0.001");
    let (eth_key, eth_info) =
        make_spot_listing(&okx_route, "ETH", "USDT", "ETH-USDT-SWAP", "0.01", "0.01");
    let btc_sel = InstrumentSelection::new(btc_key);
    let eth_sel = InstrumentSelection::new(eth_key);

    let hub = Arc::new(MockTradeHub::new());
    hub.inner.set_venue_load_fixture(
        VenueId::Binance,
        vec![spot_scope(&bin_route)],
        vec![btc_info],
    );
    hub.inner
        .set_venue_load_fixture(VenueId::Okx, vec![spot_scope(&okx_route)], vec![eth_info]);
    let live_tx_slot: Arc<Mutex<Option<StreamProducer<MarketTrade>>>> = Arc::new(Mutex::new(None));
    let sub_tx_slot = Arc::clone(&live_tx_slot);
    hub.set_on_subscribe_trades(move |_listing| {
        let (prod, stream) = data_stream_channel(64);
        *sub_tx_slot.lock() = Some(prod);
        Ok(stream)
    });
    hub.set_on_trades(|_, _| {
        Ok(vec![make_trade(
            10,
            "68999.50",
            "1.250",
            TradeSide::Buy,
            1_700_000_010_000,
        )])
    });

    let hub_setup = Arc::clone(&hub);
    let mut h = WidgetHarness::for_widget::<MarketTradesWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::from_tabs(
            vec![
                InstrumentTabEntry::with_selection(btc_sel.clone(), true),
                InstrumentTabEntry::with_selection(eth_sel.clone(), false),
            ],
            0,
        ),
        move |_rt, services, _host| register_hub(services, &hub_setup),
    );
    assert!(h.spy.venue_requests().is_empty());

    for _ in 0..2 {
        h.runtime
            .block_on(hub.inner.load(VenueId::Binance))
            .expect("load binance");
        h.runtime
            .block_on(hub.inner.load(VenueId::Okx))
            .expect("load okx");
        h.sync_venue_directory(&hub.inner);
        h.bump_catalog();
        h.pump_until(Duration::from_secs(3), |harness| {
            harness
                .visible_texts()
                .iter()
                .any(|t| t.contains("68999.50"))
        });

        h.runtime.block_on(hub.inner.disconnect(VenueId::Binance));
        h.sync_venue_directory(&hub.inner);
        h.bump_catalog();
        h.pump_frames(3, 16.6);
        assert_contains_text(h.window(), "Binance Disconnected");
        assert!(live_tx_slot.lock().as_ref().is_some_and(|p| p.is_closed()));

        h.set_venue_needs_credentials(VenueId::Binance, true);
        h.pump_frames(2, 16.6);
        assert_contains_text(h.window(), "Configure Credentials");
        h.set_venue_needs_credentials(VenueId::Binance, false);
        h.pump_frames(2, 16.6);
        assert_contains_text(h.window(), "Connect Binance");

        let tabs_cfg = h
            .manager
            .stage()
            .pane_widget_ref::<MarketTradesWidget>(&h.primary_pane)
            .expect("mt")
            .tabs()
            .config();
        assert_eq!(tabs_cfg.tabs.len(), 2);
        assert_eq!(tabs_cfg.tabs[0].selection, Some(btc_sel.clone()));
        assert!(tabs_cfg.tabs[0].pinned);
        assert_eq!(tabs_cfg.tabs[1].selection, Some(eth_sel.clone()));
    }

    h.runtime
        .block_on(hub.inner.load(VenueId::Binance))
        .expect("reload binance");
    h.sync_venue_directory(&hub.inner);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("68999.50"))
    });
    assert_not_contains_text(h.window(), "Binance Disconnected");
}
