use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use data_core::{BoxFuture, DataStream, Decimal, UnixMillis, parse_decimal};
use i18n::Locale;
use market_model::{
    Adjustment, BINANCE_SPOT, BINANCE_USD_M_PERP, Candle, CandleQuery, CapabilityId, CapabilitySet,
    CatalogReader, CatalogSnapshot, ForceOrder, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT,
    Instrument, ListingInfo, ListingKey, ListingStatus, LongShortRatioPoint, MarketDataSource,
    MarketError, MarketTrade, OKX_SPOT, OKX_SWAP, OpenInterestPoint, OrderBookSnapshot,
    OrderBookUpdate, PredictionEventDetail, PredictionEventRef, PredictionEventsPage,
    PredictionEventsQuery, PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate,
    PredictionRange, PredictionSeries, QuantityKind, ScopeDescriptor, StatsQuery, TakerVolumePoint,
    Ticker, TimeFrame, VenueId, VenueRoute, test_support::FakeMarketHub,
};
use parking_lot::Mutex;
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::{
    app::Window,
    event::InputKind,
    finance::treemap::{TILE_PAD_X, TILE_PAD_Y},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalRect, LogicalSize, px},
    resources::ResourceId,
    style::Cursor,
    text::shaper::TextShaper,
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    identity::PaneId,
    pane::{SplitPlacement, StageEnv},
    persistence::{
        PaneContentSpec, PaneSpec, SplitOrientation, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y,
    },
};
use widget_volume_heatmap::{
    DEFAULT_ATTEMPT_TIMEOUT, DEFAULT_REFRESH_INTERVAL, HeatmapTiming, MAX_TICKERS_PER_ROUTE,
    MAX_TILE_LIMIT, PriceDirection, RouteTickerAnswer, VolumeHeatmapConfig, VolumeHeatmapError,
    VolumeHeatmapWidget, combine_venue_snapshots, format_compact_notional, format_countdown,
    format_integer_grouped, is_excluded_base, parse_venue_spot_snapshot, spot_readable_venues,
    spot_routes_of, venue_brand_icon,
};

const ALL_TICKERS_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

const EXCLUDED_BASES: [&str; 19] = [
    "USDT", "USDC", "FDUSD", "USD", "USD1", "USDS", "USDE", "DAI", "TUSD", "PYUSD", "RLUSD",
    "USDP", "BUSD", "USDG", "BFUSD", "XUSD", "U", "EUR", "EURI",
];

type RouteTickersAnswer = Result<Vec<Ticker>, MarketError>;

struct FakeHeatmapRig {
    hub: FakeMarketHub,
    binance_spot: VenueRoute,
    binance_perp: VenueRoute,
    okx_spot: VenueRoute,
    okx_swap: VenueRoute,
    hl_spot: VenueRoute,
    hl_perp: VenueRoute,
    scopes: Mutex<Vec<ScopeDescriptor>>,
    listings: Mutex<Vec<ListingInfo>>,
    answers: Arc<Mutex<AHashMap<VenueRoute, RouteTickersAnswer>>>,
    fetch_counts: Arc<Mutex<AHashMap<VenueRoute, usize>>>,
    delay_ms: Arc<AtomicUsize>,
    block_binance: Arc<AtomicBool>,
}

struct UnblockGuard(Arc<AtomicBool>);

impl Drop for UnblockGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl FakeHeatmapRig {
    fn new() -> Self {
        Self {
            hub: FakeMarketHub::new(),
            binance_spot: VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            binance_perp: VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            okx_spot: VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
            okx_swap: VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            hl_spot: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
            hl_perp: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            scopes: Mutex::new(Vec::new()),
            listings: Mutex::new(Vec::new()),
            answers: Arc::new(Mutex::new(AHashMap::new())),
            fetch_counts: Arc::new(Mutex::new(AHashMap::new())),
            delay_ms: Arc::new(AtomicUsize::new(0)),
            block_binance: Arc::new(AtomicBool::new(false)),
        }
    }

    fn upsert_venue(
        &self,
        venue: VenueId,
        new_scopes: Vec<ScopeDescriptor>,
        new_listings: Vec<ListingInfo>,
    ) {
        let mut scopes = self.scopes.lock();
        scopes.retain(|s| s.route.venue != venue);
        scopes.extend(new_scopes);
        let mut listings = self.listings.lock();
        listings.retain(|l| l.key.route.venue != venue);
        listings.extend(new_listings);
        self.hub.set_catalog(scopes.clone(), listings.clone());
    }

    fn remove_venue(&self, venue: VenueId) {
        self.upsert_venue(venue, Vec::new(), Vec::new());
    }

    fn clear_all(&self) {
        self.scopes.lock().clear();
        self.listings.lock().clear();
        self.hub.set_catalog(Vec::new(), Vec::new());
    }

    fn load_binance(&self, spot_entries: Vec<ListingInfo>, perp_entries: Vec<ListingInfo>) {
        let mut combined = spot_entries;
        combined.extend(perp_entries);
        self.upsert_venue(
            VenueId::Binance,
            vec![
                ScopeDescriptor {
                    route: self.binance_spot.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.binance_perp.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
            ],
            combined,
        );
    }

    fn load_okx(&self, spot_entries: Vec<ListingInfo>, swap_entries: Vec<ListingInfo>) {
        let mut combined = spot_entries;
        combined.extend(swap_entries);
        self.upsert_venue(
            VenueId::Okx,
            vec![
                ScopeDescriptor {
                    route: self.okx_spot.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.okx_swap.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
            ],
            combined,
        );
    }

    fn load_hyperliquid(&self, spot_entries: Vec<ListingInfo>, perp_entries: Vec<ListingInfo>) {
        let mut combined = spot_entries;
        combined.extend(perp_entries);
        self.upsert_venue(
            VenueId::Hyperliquid,
            vec![
                ScopeDescriptor {
                    route: self.hl_spot.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.hl_perp.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
            ],
            combined,
        );
    }

    fn set_route_tickers(&self, route: VenueRoute, tickers: Vec<Ticker>) {
        self.answers.lock().insert(route, Ok(tickers));
    }

    fn set_route_error(&self, route: VenueRoute, error: MarketError) {
        self.answers.lock().insert(route, Err(error));
    }

    fn fetch_count(&self, route: &VenueRoute) -> usize {
        self.fetch_counts.lock().get(route).copied().unwrap_or(0)
    }

    fn total_spot_fetches(&self) -> usize {
        self.fetch_count(&self.binance_spot)
            + self.fetch_count(&self.okx_spot)
            + self.fetch_count(&self.hl_spot)
    }

    fn total_perp_fetches(&self) -> usize {
        self.fetch_count(&self.binance_perp)
            + self.fetch_count(&self.okx_swap)
            + self.fetch_count(&self.hl_perp)
    }

    fn set_delay_ms(&self, ms: usize) {
        self.delay_ms.store(ms, Ordering::Release);
    }

    fn block_binance_guard(&self) -> UnblockGuard {
        self.block_binance.store(true, Ordering::Release);
        UnblockGuard(Arc::clone(&self.block_binance))
    }
}

impl CatalogReader for FakeHeatmapRig {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.hub.snapshot()
    }

    fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.hub.subscribe_generation()
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        self.hub.supported_timeframes(route)
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        self.hub.supported_adjustments(route)
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        self.hub.order_book_depth(route)
    }
}

impl MarketDataSource for FakeHeatmapRig {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.hub.candles(query)
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.hub.subscribe_candles(listing, timeframe, adjustment)
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        self.hub.order_book(listing, depth)
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.hub.subscribe_order_book(listing, depth)
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.hub.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.hub.subscribe_trades(listing)
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.hub.subscribe_force_orders(route)
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.hub.ticker(listing)
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        *self.fetch_counts.lock().entry(route.clone()).or_insert(0) += 1;
        let answers = Arc::clone(&self.answers);
        let delay_ref = Arc::clone(&self.delay_ms);
        let block_ref = Arc::clone(&self.block_binance);
        Box::pin(async move {
            let sleep_ms = delay_ref.load(Ordering::Acquire);
            if sleep_ms > 0 {
                tokio::time::sleep(Duration::from_millis(sleep_ms as u64)).await;
            }
            if route.venue == VenueId::Binance {
                let started = tokio::time::Instant::now();
                while block_ref.load(Ordering::Acquire)
                    && started.elapsed() < Duration::from_secs(3)
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
            answers
                .lock()
                .get(&route)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()))
        })
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.hub.subscribe_ticker(listing)
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.hub.open_interest(query)
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_account_ratio(query)
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_position_ratio(query)
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.long_short_account_ratio(query)
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.hub.taker_volume(query)
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.hub.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.hub.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.hub.prediction_series(event, legs, range)
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.hub.subscribe_prediction_series(event, legs)
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.hub.prediction_order_book(event, legs, leg)
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.hub.subscribe_prediction_order_book(event, legs, leg)
    }
}

fn register_rig(services: &ServiceMap, rig: &Arc<FakeHeatmapRig>) {
    services.insert::<dyn CatalogReader>(Arc::clone(rig) as Arc<dyn CatalogReader>);
    services.insert::<dyn MarketDataSource>(Arc::clone(rig) as Arc<dyn MarketDataSource>);
}

fn listing_entry(route: &VenueRoute, instrument: Instrument, symbol: &str) -> ListingInfo {
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: parse_decimal("0.01").expect("price tick"),
        qty_step: parse_decimal("0.001").expect("qty step"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: ALL_TICKERS_CAPS,
    }
}

fn spot_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
    listing_entry(
        route,
        Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            disambiguator: None,
        },
        symbol,
    )
}

fn perp_entry(route: &VenueRoute, base: &str, symbol: &str) -> ListingInfo {
    listing_entry(
        route,
        Instrument::Perpetual {
            base: SmolStr::new(base),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        },
        symbol,
    )
}

fn make_ticker(key: ListingKey, open: &str, last: &str, quote_volume: &str) -> Ticker {
    Ticker {
        listing: key,
        timestamp: UnixMillis::ZERO,
        monotonic_id: Some(1),
        open: parse_decimal(open).expect("open"),
        high: None,
        low: None,
        last: parse_decimal(last).expect("last"),
        volume: Decimal::ZERO,
        quote_volume: Some(parse_decimal(quote_volume).expect("quote_volume")),
        mark_price: None,
        index_price: None,
    }
}

fn make_ticker_dec(
    key: ListingKey,
    monotonic_id: Option<i64>,
    open: Decimal,
    last: Decimal,
    quote_volume: Option<Decimal>,
) -> Ticker {
    Ticker {
        listing: key,
        timestamp: UnixMillis::ZERO,
        monotonic_id,
        open,
        high: None,
        low: None,
        last,
        volume: Decimal::ZERO,
        quote_volume,
        mark_price: None,
        index_price: None,
    }
}

fn decode_saved_heatmap_config(harness: &WidgetTestHarness) -> VolumeHeatmapConfig {
    let doc = harness
        .spy
        .last_saved_document()
        .expect("saved workspace document");
    let entry = doc.entries.first().expect("workspace entry");
    fn find_widget(layout: &WorkspaceLayout) -> Option<VolumeHeatmapConfig> {
        match layout {
            WorkspaceLayout::Pane { pane } => match &pane.content {
                PaneContentSpec::Widget { widget_id, config }
                    if widget_id.as_str() == "kytrix.volume_heatmap" =>
                {
                    Some(decode_or_default::<VolumeHeatmapConfig>(config.clone()))
                }
                _ => None,
            },
            WorkspaceLayout::Split { head, tail, .. } => {
                find_widget(head).or_else(|| find_widget(tail))
            }
        }
    }
    find_widget(&entry.layout).expect("volume_heatmap pane in saved document")
}

fn treemap_tile_nodes(harness: &WidgetTestHarness) -> Vec<ui::headless::DomDumpNode> {
    let treemap_group = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap")
        .expect("treemap group node");
    harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.parent == Some(treemap_group.id)
                && n.a11y_role == Some(accesskit::Role::Button)
        })
        .collect()
}

fn find_hover_card_root(window: &Window) -> Option<NodeId> {
    let portal = window.portal_root();
    let dom = ui::headless::dump_dom_nodes(window);
    dom.into_iter()
        .find(|n| n.parent == Some(portal) && (1000..2000).contains(&n.z_index))
        .map(|n| n.id)
}

fn hover_card_opacity(window: &Window, hc_root: NodeId) -> f32 {
    window.node_motion(hc_root).opacity.unwrap_or(0.0)
}

#[derive(Debug)]
struct HoverCardQuoteSnapshot {
    text: String,
    text_opacity: f32,
    empty_icon_opacity: f32,
    empty_icon_right: f32,
    cell_right: f32,
}

#[derive(Debug)]
struct HoverCardVenueSnapshot {
    venue_name: String,
    icon_id: ResourceId,
    usdt: HoverCardQuoteSnapshot,
    usdc: HoverCardQuoteSnapshot,
}

#[derive(Debug)]
struct HoverCardSnapshot {
    base: String,
    total: String,
    sections: Vec<HoverCardVenueSnapshot>,
}

fn snapshot_hover_card(window: &Window, hc_root: NodeId) -> HoverCardSnapshot {
    let children = window.children(hc_root);
    let header_row = children[0];
    let header_children = window.children(header_row);
    let base = window
        .text_content(header_children[0])
        .map_or_else(String::new, |t| t.text.to_string());
    let total = window
        .text_content(header_children[1])
        .map_or_else(String::new, |t| t.text.to_string());

    let read_quote = |row_node: NodeId| -> HoverCardQuoteSnapshot {
        let row_children = window.children(row_node);
        let cell = row_children[1];
        let cell_rect = window.node_geometry(cell).expect("cell geom").world_rect;
        let cell_children = window.children(cell);
        let value_node = cell_children[0];
        let empty_node = cell_children[1];
        let text = window
            .text_content(value_node)
            .map_or_else(String::new, |t| t.text.to_string());
        let text_opacity = window.visual_style(value_node).map_or(1.0, |v| v.opacity);
        let empty_icon_opacity = window.visual_style(empty_node).map_or(0.0, |v| v.opacity);
        let empty_rect = window
            .node_geometry(empty_node)
            .expect("empty icon geom")
            .world_rect;
        HoverCardQuoteSnapshot {
            text,
            text_opacity,
            empty_icon_opacity,
            empty_icon_right: empty_rect.right().0,
            cell_right: cell_rect.right().0,
        }
    };

    let mut sections = Vec::new();
    for &sec_root in &children[1..] {
        if window
            .layout_style(sec_root)
            .is_some_and(|ls| ls.is_display_none())
        {
            continue;
        }
        let sec_children = window.children(sec_root);
        let hdr_children = window.children(sec_children[1]);
        let icon_id = window
            .image_content(hdr_children[0])
            .expect("venue icon")
            .resource_id;
        let venue_name = window
            .text_content(hdr_children[1])
            .map_or_else(String::new, |t| t.text.to_string());
        sections.push(HoverCardVenueSnapshot {
            venue_name,
            icon_id,
            usdt: read_quote(sec_children[2]),
            usdc: read_quote(sec_children[3]),
        });
    }

    HoverCardSnapshot {
        base,
        total,
        sections,
    }
}

fn assert_all_visible_tiles_untruncated(harness: &WidgetTestHarness) {
    let window = harness.window();
    let tiles = treemap_tile_nodes(harness);
    let mut shaper = TextShaper::new();
    for tile in tiles {
        let children = window.children(tile.id);
        let title_node = children[0];
        let content = window.text_content(title_node).expect("title text content");
        assert!(
            !content.text.contains('…') && !content.text.contains("..."),
            "tile title must never truncate with ellipsis: {:?}",
            content.text
        );
        assert!(
            !content.text.contains('/'),
            "tile title must display base only without pair slash: {:?}",
            content.text
        );
        let style = content.style_override.as_ref().expect("tile title style");
        let shaped = shaper.shape(&content.text, &[], style, None);
        let avail_w = tile.width - 2.0 * TILE_PAD_X;
        let avail_h = tile.height - 2.0 * TILE_PAD_Y;
        assert!(
            shaped.width <= avail_w + 0.2 && shaped.height <= avail_h + 0.2,
            "tile title {:?} ({}x{}) overflowed inner ({}x{})",
            content.text,
            shaped.width,
            shaped.height,
            avail_w,
            avail_h
        );
        if let Some(&sub_node) = children.get(1)
            && window
                .layout_style(sub_node)
                .is_some_and(|ls| !ls.is_display_none())
            && let Some(sub) = window.text_content(sub_node)
        {
            assert!(
                !sub.text.contains('…') && !sub.text.contains("..."),
                "tile subtitle must never truncate: {:?}",
                sub.text
            );
        }
    }
}

fn build_multi_venue_rig(bases: &[(&str, &str, &str, &str, &str, &str)]) -> Arc<FakeHeatmapRig> {
    let rig = Arc::new(FakeHeatmapRig::new());
    let mut b_entries = Vec::new();
    let mut b_tickers = Vec::new();
    let mut o_entries = Vec::new();
    let mut o_tickers = Vec::new();
    let mut h_entries = Vec::new();
    let mut h_tickers = Vec::new();

    for &(base, open, last, b_usdt, o_usdt, h_usdc) in bases {
        if b_usdt != "-" {
            let be = spot_entry(&rig.binance_spot, base, "USDT", &format!("{base}USDT"));
            b_tickers.push(make_ticker(be.key.clone(), open, last, b_usdt));
            b_entries.push(be);
        }

        if o_usdt != "-" {
            let oe = spot_entry(&rig.okx_spot, base, "USDT", &format!("{base}-USDT"));
            o_tickers.push(make_ticker(oe.key.clone(), open, last, o_usdt));
            o_entries.push(oe);
        }
        if h_usdc != "-" {
            let he = spot_entry(&rig.hl_spot, base, "USDC", &format!("{base}USDC"));
            h_tickers.push(make_ticker(he.key.clone(), open, last, h_usdc));
            h_entries.push(he);
        }
    }

    let b_perp = perp_entry(&rig.binance_perp, "PERPBTC", "BTCUSDT");
    let o_swap = perp_entry(&rig.okx_swap, "PERPETH", "ETH-USDT-SWAP");
    let h_perp = perp_entry(&rig.hl_perp, "PERPSOL", "SOL-PERP");
    rig.set_route_tickers(
        rig.binance_perp.clone(),
        vec![make_ticker(b_perp.key.clone(), "100", "110", "999999999")],
    );
    rig.set_route_tickers(
        rig.okx_swap.clone(),
        vec![make_ticker(o_swap.key.clone(), "100", "110", "888888888")],
    );
    rig.set_route_tickers(
        rig.hl_perp.clone(),
        vec![make_ticker(h_perp.key.clone(), "100", "110", "777777777")],
    );

    rig.set_route_tickers(rig.binance_spot.clone(), b_tickers);
    rig.set_route_tickers(rig.okx_spot.clone(), o_tickers);
    rig.set_route_tickers(rig.hl_spot.clone(), h_tickers);
    rig.load_binance(b_entries, vec![b_perp]);
    rig.load_okx(o_entries, vec![o_swap]);
    rig.load_hyperliquid(h_entries, vec![h_perp]);
    rig
}

#[test]
fn config_roundtrip_normalize_and_descriptor_metadata() {
    assert_eq!(
        VolumeHeatmapConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.id.as_str(),
        "kytrix.volume_heatmap"
    );
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.display_name_key,
        "widget.names.volume_heatmap"
    );
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.volume_heatmap")
    );
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.category,
        WidgetCategory::Market
    );
    assert_eq!(VolumeHeatmapWidget::DESCRIPTOR.icon, IconName::Grid);
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.min_size,
        LogicalSize::new(px(320.0), px(200.0))
    );
    assert_eq!(DEFAULT_REFRESH_INTERVAL, Duration::from_secs(600));
    assert_eq!(DEFAULT_ATTEMPT_TIMEOUT, Duration::from_secs(15));
    assert_eq!(MAX_TILE_LIMIT, 30);
    assert_eq!(MAX_TICKERS_PER_ROUTE, 10_000);

    let empty: VolumeHeatmapConfig = serde_json::from_str("{}").expect("empty config");
    assert!(empty.venues.is_empty());

    let with_extra: VolumeHeatmapConfig =
        serde_json::from_str(r#"{"venues":["okx","binance","okx"],"futureField":42}"#)
            .expect("ignore unknown");
    let mut normalized = with_extra;
    normalized.normalize();
    assert_eq!(normalized.venues, vec![VenueId::Binance, VenueId::Okx]);

    let encoded = VersionedWidgetConfig::encode(&normalized).expect("encode config");
    assert_eq!(encoded.decode::<VolumeHeatmapConfig>(), Some(normalized));
}

#[test]
fn spot_only_usdt_usdc_filtering_19_excluded_bases_and_error_cases() {
    let rig = FakeHeatmapRig::new();
    let mut b_spot = Vec::new();
    let mut b_tickers = Vec::new();

    for code in EXCLUDED_BASES {
        assert!(is_excluded_base(code), "{code} must be excluded");
        let e = spot_entry(&rig.binance_spot, code, "USDT", &format!("{code}USDT"));
        b_tickers.push(make_ticker(e.key.clone(), "1", "1", "999999999"));
        b_spot.push(e);
    }
    assert!(!is_excluded_base("BTC"));
    assert!(!is_excluded_base("ETH"));
    assert!(!is_excluded_base("SOL"));

    let btc_usdt = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let btc_usdc = spot_entry(&rig.binance_spot, "BTC", "USDC", "BTCUSDC");
    let btc_fdusd = spot_entry(&rig.binance_spot, "BTC", "FDUSD", "BTCFDUSD");
    let btc_usd = spot_entry(&rig.binance_spot, "BTC", "USD", "BTCUSD");
    let btc_eur = spot_entry(&rig.binance_spot, "BTC", "EUR", "BTCEUR");
    let btc_btc = spot_entry(&rig.binance_spot, "ETH", "BTC", "ETHBTC");
    let btc_usdt0 = spot_entry(&rig.binance_spot, "SOL", "USDT0", "SOLUSDT0");

    let mut delisted_eth = spot_entry(&rig.binance_spot, "DELIST", "USDT", "DELISTUSDT");
    delisted_eth.status = ListingStatus::Settled;

    b_tickers.push(make_ticker_dec(
        btc_usdt.key.clone(),
        Some(1),
        parse_decimal("60000").unwrap(),
        parse_decimal("62000").unwrap(),
        Some(parse_decimal("100").unwrap()),
    ));
    b_tickers.push(make_ticker_dec(
        btc_usdt.key.clone(),
        Some(2),
        parse_decimal("60000").unwrap(),
        parse_decimal("63000").unwrap(),
        Some(parse_decimal("500").unwrap()),
    ));
    b_tickers.push(make_ticker_dec(
        btc_usdc.key.clone(),
        Some(1),
        parse_decimal("60000").unwrap(),
        parse_decimal("63000").unwrap(),
        Some(parse_decimal("250").unwrap()),
    ));
    b_tickers.push(make_ticker(
        btc_fdusd.key.clone(),
        "60000",
        "63000",
        "900000",
    ));
    b_tickers.push(make_ticker(btc_usd.key.clone(), "60000", "63000", "900000"));
    b_tickers.push(make_ticker(btc_eur.key.clone(), "60000", "63000", "900000"));
    b_tickers.push(make_ticker(btc_btc.key.clone(), "0.05", "0.06", "900000"));
    b_tickers.push(make_ticker(btc_usdt0.key.clone(), "100", "110", "900000"));
    b_tickers.push(make_ticker(delisted_eth.key.clone(), "10", "11", "900000"));
    b_tickers.push(make_ticker_dec(
        btc_usdt.key.clone(),
        Some(99),
        parse_decimal("60000").unwrap(),
        parse_decimal("63000").unwrap(),
        Some(parse_decimal("-100").unwrap()),
    ));

    b_spot.extend([
        btc_usdt.clone(),
        btc_usdc,
        btc_fdusd,
        btc_usd,
        btc_eur,
        btc_btc,
        btc_usdt0,
        delisted_eth,
    ]);

    let perp = perp_entry(&rig.binance_perp, "ONLYPERP", "ONLYPERPUSDT");
    rig.load_binance(b_spot.clone(), vec![perp.clone()]);
    let okx_swap_only = perp_entry(&rig.okx_swap, "OKXSWAP", "OKX-USDT-SWAP");
    rig.upsert_venue(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: rig.okx_swap.clone(),
            capabilities: ALL_TICKERS_CAPS,
            has_catalog: true,
        }],
        vec![okx_swap_only],
    );
    let hl_spot = spot_entry(&rig.hl_spot, "HYPE", "USDC", "HYPEUSDC");
    let hl_perp = perp_entry(&rig.hl_perp, "HYPE", "HYPE-PERP");
    rig.load_hyperliquid(vec![hl_spot], vec![hl_perp]);

    let snap = rig.snapshot();
    assert_eq!(
        spot_readable_venues(&snap),
        vec![VenueId::Binance, VenueId::Hyperliquid]
    );
    assert_eq!(
        spot_routes_of(&snap, VenueId::Binance),
        vec![rig.binance_spot.clone()]
    );
    assert!(spot_routes_of(&snap, VenueId::Okx).is_empty());
    assert_eq!(
        spot_routes_of(&snap, VenueId::Hyperliquid),
        vec![rig.hl_spot.clone()]
    );

    let parsed = parse_venue_spot_snapshot(
        VenueId::Binance,
        vec![
            RouteTickerAnswer {
                listings: b_spot,
                tickers: b_tickers,
            },
            RouteTickerAnswer {
                listings: vec![perp.clone()],
                tickers: vec![make_ticker(perp.key, "10", "12", "999999")],
            },
        ],
    )
    .expect("parse binance");

    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(parsed.entries[0].base.as_str(), "BTC");
    assert!(parsed.entries[0].usdt_listed);
    assert!(parsed.entries[0].usdc_listed);
    assert_eq!(parsed.entries[0].usdt_notional, Decimal::from(500));
    assert_eq!(parsed.entries[0].usdc_notional, Decimal::from(250));

    let unnamed = spot_entry(&rig.binance_spot, "", "USDT", "NONAME");
    let err_unnamed = parse_venue_spot_snapshot(
        VenueId::Binance,
        vec![RouteTickerAnswer {
            listings: vec![unnamed],
            tickers: Vec::new(),
        }],
    )
    .expect_err("unnamed base must fail");
    assert!(matches!(
        err_unnamed,
        VolumeHeatmapError::AssetNotNamed { .. }
    ));

    let b1 = spot_entry(&rig.binance_spot, "OVER", "USDT", "OVERUSDT");
    let o1 = spot_entry(&rig.okx_spot, "OVER", "USDT", "OVER-USDT");
    let s1 = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Binance,
            vec![RouteTickerAnswer {
                listings: vec![b1.clone()],
                tickers: vec![make_ticker_dec(
                    b1.key,
                    Some(1),
                    Decimal::ONE,
                    Decimal::ONE,
                    Some(Decimal::MAX),
                )],
            }],
        )
        .expect("s1"),
    );
    let s2 = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Okx,
            vec![RouteTickerAnswer {
                listings: vec![o1.clone()],
                tickers: vec![make_ticker_dec(
                    o1.key,
                    Some(1),
                    Decimal::ONE,
                    Decimal::ONE,
                    Some(Decimal::ONE),
                )],
            }],
        )
        .expect("s2"),
    );
    let err_overflow =
        combine_venue_snapshots(&[VenueId::Binance, VenueId::Okx], &[s1, s2]).unwrap_err();
    assert!(matches!(
        err_overflow,
        VolumeHeatmapError::NotionalOverflow { .. }
    ));
}

#[test]
fn aggregation_top30_tiebreak_weighted_direction_unlisted_vs_zero_and_formatting() {
    let b_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let o_route = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let h_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);

    let mut b_listings = Vec::new();
    let mut b_tickers = Vec::new();
    let mut o_listings = Vec::new();
    let mut o_tickers = Vec::new();
    let mut h_listings = Vec::new();
    let mut h_tickers = Vec::new();

    let tie_z = spot_entry(&b_route, "ZETA", "USDT", "ZETAUSDT");
    let tie_a = spot_entry(&b_route, "ALFA", "USDT", "ALFAUSDT");
    b_tickers.push(make_ticker(tie_z.key.clone(), "100", "110", "600000"));
    b_tickers.push(make_ticker(tie_a.key.clone(), "100", "90", "600000"));
    b_listings.extend([tie_z, tie_a]);

    let b_dir = spot_entry(&b_route, "DIR", "USDT", "DIRUSDT");
    let o_dir = spot_entry(&o_route, "DIR", "USDT", "DIR-USDT");
    let h_dir_zero_open = spot_entry(&h_route, "DIR", "USDC", "DIRUSDC");
    b_tickers.push(make_ticker(b_dir.key.clone(), "100", "120", "300000"));
    o_tickers.push(make_ticker(o_dir.key.clone(), "100", "90", "100000"));
    h_tickers.push(make_ticker(
        h_dir_zero_open.key.clone(),
        "0",
        "500",
        "100000",
    ));
    b_listings.push(b_dir);
    o_listings.push(o_dir);
    h_listings.push(h_dir_zero_open);

    let b_flat = spot_entry(&b_route, "FLAT0", "USDT", "FLAT0USDT");
    let o_flat = spot_entry(&o_route, "FLAT0", "USDT", "FLAT0-USDT");
    b_tickers.push(make_ticker(b_flat.key.clone(), "0", "120", "250000"));
    o_tickers.push(make_ticker(o_flat.key.clone(), "100", "100", "0"));
    b_listings.push(b_flat);
    o_listings.push(o_flat);

    let b_listed_zero = spot_entry(&b_route, "ZLIST", "USDT", "ZLISTUSDT");
    let o_listed_pos = spot_entry(&o_route, "ZLIST", "USDC", "ZLIST-USDC");
    b_tickers.push(make_ticker(b_listed_zero.key.clone(), "10", "10", "0"));
    o_tickers.push(make_ticker(o_listed_pos.key.clone(), "10", "12", "450000"));
    b_listings.push(b_listed_zero);
    o_listings.push(o_listed_pos);

    let b_all_zero = spot_entry(&b_route, "ALLZERO", "USDT", "ALLZEROUSDT");
    b_tickers.push(make_ticker(b_all_zero.key.clone(), "10", "10", "0"));
    b_listings.push(b_all_zero);

    for i in 0..32usize {
        let base = format!("C{i:02}");
        let be = spot_entry(&b_route, &base, "USDT", &format!("{base}USDT"));
        let vol = format!("{}", (40 - i) * 1000);
        b_tickers.push(make_ticker(be.key.clone(), "100", "105", &vol));
        b_listings.push(be);
    }

    let snap_b = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Binance,
            vec![RouteTickerAnswer {
                listings: b_listings,
                tickers: b_tickers,
            }],
        )
        .unwrap(),
    );
    let snap_o = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Okx,
            vec![RouteTickerAnswer {
                listings: o_listings,
                tickers: o_tickers,
            }],
        )
        .unwrap(),
    );
    let snap_h = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Hyperliquid,
            vec![RouteTickerAnswer {
                listings: h_listings,
                tickers: h_tickers,
            }],
        )
        .unwrap(),
    );

    let tiles = combine_venue_snapshots(
        &[VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid],
        &[snap_b, snap_o, snap_h],
    )
    .expect("combine");

    assert_eq!(tiles.len(), MAX_TILE_LIMIT);
    assert!(!tiles.iter().any(|t| t.base_label == "ALLZERO"));

    assert_eq!(tiles[0].base_label.as_str(), "ALFA");
    assert_eq!(tiles[1].base_label.as_str(), "ZETA");
    assert_eq!(tiles[0].total_notional, Decimal::from(600_000));
    assert_eq!(tiles[1].total_notional, Decimal::from(600_000));
    assert_eq!(tiles[0].direction, PriceDirection::Down);
    assert_eq!(tiles[1].direction, PriceDirection::Up);

    let dir_tile = tiles.iter().find(|t| t.base_label == "DIR").unwrap();
    assert_eq!(dir_tile.total_notional, Decimal::from(500_000));
    assert_eq!(dir_tile.direction, PriceDirection::Up);
    assert_eq!(
        dir_tile.venues.iter().map(|v| v.venue).collect::<Vec<_>>(),
        vec![VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid]
    );

    let flat_tile = tiles.iter().find(|t| t.base_label == "FLAT0").unwrap();
    assert_eq!(flat_tile.direction, PriceDirection::Flat);

    let zlist_tile = tiles.iter().find(|t| t.base_label == "ZLIST").unwrap();
    assert_eq!(zlist_tile.venues.len(), 3);
    let z_okx = &zlist_tile.venues[0];
    let z_bin = &zlist_tile.venues[1];
    let z_hl = &zlist_tile.venues[2];
    assert_eq!(z_okx.venue, VenueId::Okx);
    assert_eq!(z_okx.usdt_notional, None);
    assert_eq!(z_okx.usdc_notional, Some(Decimal::from(450_000)));
    assert_eq!(z_okx.usdt_label, None);
    assert_eq!(z_okx.usdc_label.as_deref(), Some("450,000"));
    assert_eq!(z_bin.venue, VenueId::Binance);
    assert_eq!(z_bin.usdt_notional, Some(Decimal::ZERO));
    assert_eq!(z_bin.usdc_notional, None);
    assert_eq!(z_bin.usdt_label.as_deref(), Some("0"));
    assert_eq!(z_hl.venue, VenueId::Hyperliquid);
    assert_eq!(z_hl.usdt_notional, None);
    assert_eq!(z_hl.usdc_notional, None);
    assert_eq!(z_hl.subtotal, Decimal::ZERO);

    assert_eq!(format_integer_grouped(Decimal::ZERO).as_str(), "0");
    assert_eq!(
        format_integer_grouped(parse_decimal("0.5").unwrap()).as_str(),
        "1"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("1.49").unwrap()).as_str(),
        "1"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("1.5").unwrap()).as_str(),
        "2"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("2.5").unwrap()).as_str(),
        "3"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("-1.5").unwrap()).as_str(),
        "-2"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("999.6").unwrap()).as_str(),
        "1,000"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("1234567.5").unwrap()).as_str(),
        "1,234,568"
    );
    assert_eq!(
        format_compact_notional(parse_decimal("2490000000").unwrap()).as_str(),
        "2.49B"
    );
    assert_eq!(format_countdown(600_000).as_str(), "10m");
    assert_eq!(format_countdown(60_001).as_str(), "2m");
    assert_eq!(format_countdown(60_000).as_str(), "60s");
    assert_eq!(format_countdown(59_001).as_str(), "60s");
    assert_eq!(format_countdown(3_599_001).as_str(), "1h00m");
    assert_eq!(format_countdown(3_600_000).as_str(), "1h00m");
    assert_eq!(format_countdown(7_140_000).as_str(), "1h59m");
    assert_eq!(format_countdown(7_141_000).as_str(), "2h00m");
    assert_eq!(venue_brand_icon(VenueId::Binance), IconName::BrandBinance);
    assert_eq!(venue_brand_icon(VenueId::Okx), IconName::BrandOkx);
    assert_eq!(
        venue_brand_icon(VenueId::Hyperliquid),
        IconName::BrandHyperliquid
    );
}

#[derive(Clone, Debug)]
struct SynthRow {
    venue_idx: usize,
    base_idx: usize,
    quote_kind: u8,
    status_active: bool,
    open: u64,
    last: u64,
    quote_vol: Option<i64>,
}

fn synth_row_strategy() -> impl Strategy<Value = SynthRow> {
    (
        0usize..3,
        0usize..42,
        0u8..4,
        any::<bool>(),
        prop_oneof![Just(0u64), 1u64..50_000],
        1u64..60_000,
        prop_oneof![
            Just(None),
            Just(Some(0i64)),
            Just(Some(-50i64)),
            (1i64..10_000_000).prop_map(Some),
        ],
    )
        .prop_map(
            |(venue_idx, base_idx, quote_kind, status_active, open, last, quote_vol)| SynthRow {
                venue_idx,
                base_idx,
                quote_kind,
                status_active,
                open,
                last,
                quote_vol,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn prop_parse_and_combine_invariants(
        rows in prop::collection::vec(synth_row_strategy(), 1..120),
        sel_mask in 1u8..8,
    ) {
        let venues = [VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid];
        let routes = [
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        ];
        let mut answers: [Vec<RouteTickerAnswer>; 3] = [
            vec![RouteTickerAnswer { listings: Vec::new(), tickers: Vec::new() }],
            vec![RouteTickerAnswer { listings: Vec::new(), tickers: Vec::new() }],
            vec![RouteTickerAnswer { listings: Vec::new(), tickers: Vec::new() }],
        ];
        for (idx, row) in rows.into_iter().enumerate() {
            let base = if row.base_idx == 40 {
                "USDT"
            } else if row.base_idx == 41 {
                "EUR"
            } else {
                ""
            };
            let base_str = if base.is_empty() {
                format!("A{:02}", row.base_idx)
            } else {
                base.to_owned()
            };
            let quote = match row.quote_kind {
                0 => "USDT",
                1 => "USDC",
                2 => "FDUSD",
                _ => "BTC",
            };
            let mut info = spot_entry(
                &routes[row.venue_idx],
                &base_str,
                quote,
                &format!("{base_str}{quote}_{idx}"),
            );
            if !row.status_active {
                info.status = ListingStatus::Settled;
            }
            let t = make_ticker_dec(
                info.key.clone(),
                Some(idx as i64),
                Decimal::from(row.open),
                Decimal::from(row.last),
                row.quote_vol.map(Decimal::from),
            );
            answers[row.venue_idx][0].listings.push(info);
            answers[row.venue_idx][0].tickers.push(t);
        }

        let mut selected = Vec::new();
        let mut snaps = Vec::new();
        for i in 0..3 {
            if (sel_mask & (1 << i)) != 0 {
                selected.push(venues[i]);
                let snap = parse_venue_spot_snapshot(venues[i], answers[i].clone()).expect("parse");
                snaps.push(Arc::new(snap));
            }
        }

        let tiles = combine_venue_snapshots(&selected, &snaps).expect("combine");
        prop_assert!(tiles.len() <= MAX_TILE_LIMIT);

        for pair in tiles.windows(2) {
            prop_assert!(pair[0].total_notional >= pair[1].total_notional);
            if pair[0].total_notional == pair[1].total_notional {
                prop_assert!(pair[0].base_label < pair[1].base_label);
            }
        }
        for tile in tiles.iter() {
            prop_assert!(!is_excluded_base(&tile.base_label));
            prop_assert!(tile.total_notional > Decimal::ZERO);
            prop_assert!(tile.notional_weight.is_finite() && tile.notional_weight > 0.0 && tile.notional_weight <= 1.0);
            prop_assert_eq!(tile.venues.len(), selected.len());
            let mut sum = Decimal::ZERO;
            for vb in &tile.venues {
                let expected_sub = vb.usdt_notional.unwrap_or(Decimal::ZERO)
                    + vb.usdc_notional.unwrap_or(Decimal::ZERO);
                prop_assert_eq!(vb.subtotal, expected_sub);
                sum += vb.subtotal;
            }
            prop_assert_eq!(sum, tile.total_notional);
            for vp in tile.venues.windows(2) {
                prop_assert!(vp[0].subtotal >= vp[1].subtotal);
                if vp[0].subtotal == vp[1].subtotal {
                    prop_assert!(vp[0].venue < vp[1].venue);
                }
            }
        }
    }
}

#[test]
fn fresh_mount_defaults_empty_multiselect_cache_reuse_and_uncheck_zero_http() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |_rt, services, _host| {
            let rig = build_multi_venue_rig(&[
                ("BTC", "60000", "63000", "50000000", "30000000", "20000000"),
                ("ETH", "3000", "2900", "20000000", "15000000", "-"),
                ("SOL", "140", "154", "-", "10000000", "12000000"),
            ]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    let rig = rig_slot.lock().clone().expect("rig");
    assert!(harness.pump_until_idle(60).idle);
    assert_eq!(rig.total_spot_fetches(), 0);
    assert_eq!(rig.total_perp_fetches(), 0);
    assert_contains_text(harness.window(), "Select at least one market");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "Select markets",
    );

    let _refresh_btn = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Button,
        "Refresh the volume heatmap now",
    )
    .expect("refresh button");
    harness.click_a11y(accesskit::Role::Button, "Refresh the volume heatmap now");
    harness.pump_frames(3, 16.6);
    assert_eq!(rig.total_spot_fetches(), 0);

    harness.click_a11y(accesskit::Role::ComboBox, "Select markets");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");

    harness.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert_eq!(rig.fetch_count(&rig.binance_spot), 1);
    assert_eq!(rig.fetch_count(&rig.okx_spot), 0);
    assert_eq!(rig.fetch_count(&rig.hl_spot), 0);
    assert_eq!(rig.total_perp_fetches(), 0);
    assert_not_contains_text(harness.window(), "SOL");

    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "SOL")
    });
    assert_eq!(rig.fetch_count(&rig.binance_spot), 1);
    assert_eq!(rig.fetch_count(&rig.okx_spot), 1);
    assert_eq!(rig.fetch_count(&rig.hl_spot), 0);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance +1");

    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.pump_until(Duration::from_secs(3), |_| {
        rig.fetch_count(&rig.hl_spot) == 1
    });
    assert_eq!(rig.fetch_count(&rig.binance_spot), 1);
    assert_eq!(rig.fetch_count(&rig.okx_spot), 1);
    assert_eq!(rig.fetch_count(&rig.hl_spot), 1);
    assert_eq!(rig.total_perp_fetches(), 0);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance +2");

    let fetches_before_uncheck = rig.total_spot_fetches();
    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    harness.pump_frames(3, 16.6);
    assert_eq!(rig.total_spot_fetches(), fetches_before_uncheck);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance +1");

    harness.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    harness.pump_frames(3, 16.6);
    assert_eq!(rig.total_spot_fetches(), fetches_before_uncheck);
    assert_contains_text(harness.window(), "Select at least one market");
    assert!(decode_saved_heatmap_config(&harness).venues.is_empty());
    assert!(harness.pump_until_idle(120).idle);

    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC") && h.visible_texts().iter().any(|t| t == "SOL")
    });
    assert_eq!(rig.total_spot_fetches(), fetches_before_uncheck);
    assert_eq!(rig.fetch_count(&rig.hl_spot), 1);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Hyperliquid");
    assert_eq!(
        decode_saved_heatmap_config(&harness).venues,
        vec![VenueId::Hyperliquid]
    );
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn single_venue_connected_keeps_multiselect_enabled() {
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![make_ticker(btc.key.clone(), "60000", "62000", "50000000")],
            );
            rig.load_binance(vec![btc], Vec::new());
            register_rig(services, &rig);
        },
    );

    assert!(harness.pump_until_idle(60).idle);
    harness.click_a11y(accesskit::Role::ComboBox, "Select markets");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
}

#[test]
fn manual_and_timer_refresh_strict_consistency_failure_and_timeout_recovery() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
        },
        move |_rt, services, _host| {
            let rig = build_multi_venue_rig(&[
                ("BTC", "60000", "64000", "100000000", "50000000", "-"),
                ("ETH", "3000", "3100", "60000000", "30000000", "-"),
            ]);
            register_rig(services, &rig);
            services.insert(Arc::new(HeatmapTiming {
                refresh_interval: Duration::from_millis(140),
                attempt_timeout: Duration::from_millis(80),
            }));
            *rig_init.lock() = Some(rig);
        },
    );

    let rig = rig_slot.lock().clone().expect("rig");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });

    let b_before = rig.fetch_count(&rig.binance_spot);
    let o_before = rig.fetch_count(&rig.okx_spot);
    harness.pump_until(Duration::from_secs(3), |_| {
        rig.fetch_count(&rig.binance_spot) > b_before && rig.fetch_count(&rig.okx_spot) > o_before
    });

    let b_manual = rig.fetch_count(&rig.binance_spot);
    let o_manual = rig.fetch_count(&rig.okx_spot);
    rig.set_route_error(rig.okx_spot.clone(), MarketError::ServiceClosed);
    harness.click_a11y(accesskit::Role::Button, "Refresh the volume heatmap now");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert!(rig.fetch_count(&rig.binance_spot) > b_manual);
    assert!(rig.fetch_count(&rig.okx_spot) > o_manual);
    assert_contains_text(harness.window(), "BTC");
    assert_contains_text(harness.window(), "ETH");
    assert_has_a11y_role(harness.window(), accesskit::Role::Alert, "");

    let okx_btc = ListingKey::new(rig.okx_spot.clone(), "BTC/USDT");
    let okx_eth = ListingKey::new(rig.okx_spot.clone(), "ETH/USDT");
    rig.set_route_tickers(
        rig.okx_spot.clone(),
        vec![
            make_ticker(okx_btc.clone(), "60000", "65000", "80000000"),
            make_ticker(okx_eth, "3000", "3200", "40000000"),
        ],
    );
    rig.set_delay_ms(200);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("did not answer"))
    });
    assert_contains_text(harness.window(), "BTC");

    rig.set_delay_ms(0);
    let okx_sol = spot_entry(&rig.okx_spot, "SOL", "USDT", "SOL-USDT");
    let o_entries = vec![
        spot_entry(&rig.okx_spot, "BTC", "USDT", "BTC-USDT"),
        spot_entry(&rig.okx_spot, "ETH", "USDT", "ETH-USDT"),
        okx_sol.clone(),
    ];
    rig.load_okx(o_entries, Vec::new());
    rig.set_route_tickers(
        rig.okx_spot.clone(),
        vec![
            make_ticker(okx_btc, "60000", "65000", "80000000"),
            make_ticker(okx_sol.key, "140", "160", "90000000"),
        ],
    );
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "SOL")
    });
    assert_not_contains_text(harness.window(), "Retry");
    assert_eq!(rig.total_perp_fetches(), 0);
}

#[test]
fn route_ticker_cap_and_empty_qualifying_data_states() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let usdc = spot_entry(&rig.binance_spot, "USDC", "USDT", "USDCUSDT");
            let over_cap: Vec<Ticker> = (0..=MAX_TICKERS_PER_ROUTE)
                .map(|i| {
                    let mut t = make_ticker(btc.key.clone(), "100", "110", "50000");
                    t.monotonic_id = Some(i as i64);
                    t
                })
                .collect();
            rig.set_route_tickers(rig.binance_spot.clone(), over_cap);
            rig.load_binance(vec![btc, usdc], Vec::new());
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("10001"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let rig = rig_slot.lock().clone().expect("rig");
    let usdc_key = ListingKey::new(rig.binance_spot.clone(), "USDC/USDT");
    rig.set_route_tickers(
        rig.binance_spot.clone(),
        vec![make_ticker(usdc_key, "1", "1", "50000000")],
    );
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn dynamic_catalog_reconcile_never_autoselects_and_preserves_config_when_offline() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let btc_b = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let eth_o = spot_entry(&rig.okx_spot, "ETH", "USDT", "ETH-USDT");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![make_ticker(btc_b.key.clone(), "60000", "63000", "80000000")],
            );
            rig.set_route_tickers(
                rig.okx_spot.clone(),
                vec![make_ticker(eth_o.key.clone(), "3000", "3200", "40000000")],
            );
            rig.load_binance(vec![btc_b], Vec::new());
            rig.load_okx(vec![eth_o], Vec::new());
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    let rig = rig_slot.lock().clone().expect("rig");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC") && h.visible_texts().iter().any(|t| t == "ETH")
    });

    let sol_hl = spot_entry(&rig.hl_spot, "SOL", "USDC", "SOLUSDC");
    rig.set_route_tickers(
        rig.hl_spot.clone(),
        vec![make_ticker(sol_hl.key.clone(), "140", "150", "90000000")],
    );
    rig.load_hyperliquid(vec![sol_hl], Vec::new());
    harness.bump_catalog();
    harness.pump_frames(4, 16.6);
    assert_not_contains_text(harness.window(), "SOL");
    assert_eq!(rig.fetch_count(&rig.hl_spot), 0);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance +1");

    rig.remove_venue(VenueId::Okx);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        !h.visible_texts().iter().any(|t| t == "ETH")
    });
    assert_eq!(
        decode_saved_heatmap_config(&harness).venues,
        vec![VenueId::Binance]
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance");

    let fetches_before_disconnect = rig.fetch_count(&rig.binance_spot);
    rig.clear_all();
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("This market has not been loaded yet"))
    });
    let w_cfg = harness
        .manager
        .stage()
        .pane_widget_ref::<VolumeHeatmapWidget>(&harness.primary_pane)
        .expect("widget")
        .config();
    assert_eq!(w_cfg.venues, vec![VenueId::Binance]);

    let btc_b = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    rig.set_route_tickers(
        rig.binance_spot.clone(),
        vec![make_ticker(btc_b.key.clone(), "60000", "64000", "95000000")],
    );
    rig.load_binance(vec![btc_b.clone()], Vec::new());
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC") && h.visible_texts().iter().any(|t| t == "95M")
    });
    assert!(rig.fetch_count(&rig.binance_spot) > fetches_before_disconnect);

    let fetches_before_route_change = rig.fetch_count(&rig.binance_spot);
    let alt_spot = VenueRoute::new_static(VenueId::Binance, "spot-alt");
    let doge_alt = spot_entry(&alt_spot, "DOGE", "USDT", "DOGEUSDT");
    rig.set_route_tickers(
        alt_spot.clone(),
        vec![make_ticker(
            doge_alt.key.clone(),
            "0.20",
            "0.24",
            "45000000",
        )],
    );
    rig.upsert_venue(
        VenueId::Binance,
        vec![
            ScopeDescriptor {
                route: rig.binance_spot.clone(),
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: alt_spot.clone(),
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
        ],
        vec![btc_b, doge_alt],
    );
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "DOGE")
    });
    assert!(rig.fetch_count(&rig.binance_spot) > fetches_before_route_change);
    assert!(rig.fetch_count(&alt_spot) >= 1);
}

#[test]
fn tile_display_hover_card_flip_empty_icon_small_pane_and_visual_gates() {
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let b_btc_usdt = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let b_btc_usdc = spot_entry(&rig.binance_spot, "BTC", "USDC", "BTCUSDC");
            let b_eth_usdt = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
            let b_sol_usdt = spot_entry(&rig.binance_spot, "SOL", "USDT", "SOLUSDT");

            let o_btc_usdt = spot_entry(&rig.okx_spot, "BTC", "USDT", "BTC-USDT");
            let h_btc_usdc = spot_entry(&rig.hl_spot, "BTC", "USDC", "BTCUSDC");

            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![
                    make_ticker(b_btc_usdt.key.clone(), "60000", "65000", "120000000"),
                    make_ticker(b_btc_usdc.key.clone(), "60000", "65000", "80000000"),
                    make_ticker(b_eth_usdt.key.clone(), "3000", "2850", "90000000"),
                    make_ticker(b_sol_usdt.key.clone(), "150", "150", "30000000"),
                ],
            );
            rig.set_route_tickers(
                rig.okx_spot.clone(),
                vec![make_ticker(
                    o_btc_usdt.key.clone(),
                    "60000",
                    "64000",
                    "60000000",
                )],
            );
            rig.set_route_tickers(
                rig.hl_spot.clone(),
                vec![make_ticker(
                    h_btc_usdc.key.clone(),
                    "60000",
                    "64500",
                    "40000000",
                )],
            );

            rig.load_binance(
                vec![b_btc_usdt, b_btc_usdc, b_eth_usdt, b_sol_usdt],
                Vec::new(),
            );
            rig.load_okx(vec![o_btc_usdt], Vec::new());
            rig.load_hyperliquid(vec![h_btc_usdc], Vec::new());
            register_rig(services, &rig);
        },
    );

    harness.set_reduce_motion(true);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
            && h.visible_texts().iter().any(|t| t == "ETH")
            && h.visible_texts().iter().any(|t| t == "SOL")
    });
    assert!(harness.pump_until_idle(120).idle);

    assert_not_contains_text(harness.window(), "BTC/USDT");
    assert_not_contains_text(harness.window(), "…");
    assert_all_visible_tiles_untruncated(&harness);

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    let treemap_group = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap")
        .expect("treemap group");
    let body_rect = LogicalRect::new(
        px(treemap_group.x),
        px(treemap_group.y),
        px(treemap_group.width),
        px(treemap_group.height),
    );
    let tiles = treemap_tile_nodes(&harness);
    assert_eq!(tiles.len(), 3);
    for tile in &tiles {
        assert_non_zero_area(harness.window(), tile.id);
        assert_contained_within(harness.window(), tile.id, pane_container, 2.0);
    }

    let btc_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("btc tile")
        .clone();
    let eth_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("ETH "))
        })
        .expect("eth tile")
        .clone();

    let move_outcome = harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: ui::math::LogicalPoint::new(
                px(btc_tile.x + btc_tile.width * 0.5),
                px(btc_tile.y + btc_tile.height * 0.5),
            ),
            modifiers: ui::event::Modifiers::empty(),
        },
    );
    assert_eq!(move_outcome.cursor, Cursor::Default);
    harness.pump_frames(2, 16.6);

    harness.click(
        btc_tile.x + btc_tile.width * 0.5,
        btc_tile.y + btc_tile.height * 0.5,
    );
    assert!(harness.spy.picker_requests().is_empty());

    let hc_root = find_hover_card_root(harness.window()).expect("hover card root");
    assert!(hover_card_opacity(harness.window(), hc_root) > 0.9);
    let snap_btc = snapshot_hover_card(harness.window(), hc_root);
    assert_eq!(snap_btc.base, "BTC");
    assert_eq!(snap_btc.total, "300M");
    assert_eq!(snap_btc.sections.len(), 3);
    assert_eq!(snap_btc.sections[0].venue_name, "Binance");
    assert_eq!(
        snap_btc.sections[0].icon_id,
        IconName::BrandBinance.resource_id()
    );
    assert_eq!(snap_btc.sections[0].usdt.text, "120,000,000");
    assert!(snap_btc.sections[0].usdt.text_opacity > 0.9);
    assert!(snap_btc.sections[0].usdt.empty_icon_opacity < 0.05);
    assert_eq!(snap_btc.sections[0].usdc.text, "80,000,000");

    assert_eq!(snap_btc.sections[1].venue_name, "OKX");
    assert_eq!(
        snap_btc.sections[1].icon_id,
        IconName::BrandOkx.resource_id()
    );
    assert_eq!(snap_btc.sections[1].usdt.text, "60,000,000");
    assert!(snap_btc.sections[1].usdc.text_opacity < 0.05);
    assert!(snap_btc.sections[1].usdc.empty_icon_opacity > 0.9);
    assert!(
        (snap_btc.sections[1].usdc.empty_icon_right - snap_btc.sections[1].usdc.cell_right).abs()
            <= 1.0
    );

    assert_eq!(snap_btc.sections[2].venue_name, "Hyperliquid");
    assert_eq!(
        snap_btc.sections[2].icon_id,
        IconName::BrandHyperliquid.resource_id()
    );
    assert!(snap_btc.sections[2].usdt.empty_icon_opacity > 0.9);
    assert_eq!(snap_btc.sections[2].usdc.text, "40,000,000");

    harness.hover(
        eth_tile.x + eth_tile.width * 0.5,
        eth_tile.y + eth_tile.height * 0.5,
    );
    harness.pump_frames(2, 16.6);
    let snap_eth = snapshot_hover_card(harness.window(), hc_root);
    assert_eq!(snap_eth.base, "ETH");
    assert_eq!(snap_eth.total, "90M");
    assert_eq!(snap_eth.sections.len(), 3);
    assert_eq!(snap_eth.sections[0].venue_name, "Binance");
    assert_eq!(snap_eth.sections[0].usdt.text, "90,000,000");
    assert!(snap_eth.sections[0].usdc.empty_icon_opacity > 0.9);
    assert!(snap_eth.sections[1].usdt.empty_icon_opacity > 0.9);
    assert!(snap_eth.sections[2].usdc.empty_icon_opacity > 0.9);

    let right_tile = tiles
        .iter()
        .max_by(|a, b| (a.x + a.width).total_cmp(&(b.x + b.width)))
        .expect("rightmost tile");
    let edge_x = (right_tile.x + right_tile.width - 6.0).max(right_tile.x + 2.0);
    let edge_y = (right_tile.y + right_tile.height - 6.0).max(right_tile.y + 2.0);
    harness.hover(edge_x, edge_y);
    harness.pump_frames(2, 16.6);
    let hc_rect = harness
        .window()
        .node_geometry(hc_root)
        .expect("hc geom")
        .world_rect;
    assert!(
        hc_rect.right().0 <= edge_x + 1.0,
        "hover card must flip left near right edge: {hc_rect:?} vs cursor_x={edge_x}"
    );
    assert!(hc_rect.bottom().0 <= 800.0 - 7.5);
    assert!(hc_rect.origin.x.0 >= 7.5);

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frames(2, 16.6);
    assert!(hover_card_opacity(harness.window(), hc_root) < 0.05);

    let intl_img = harness.readback();
    assert_not_blank(&intl_img);
    assert_region_non_uniform(&intl_img, body_rect);
    assert_no_visible_text_overlap(harness.window());

    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.pump_frames(2, 16.6);
    let asia_img = harness.readback();
    assert_region_changed(&intl_img, &asia_img, body_rect, 0.20);
    harness.set_market_scheme(MarketColorScheme::International);

    harness.set_language(Locale::ZhCn);
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "币安 +2");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(Locale::En);

    harness.click_a11y(accesskit::Role::ComboBox, "Binance +2");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    harness.key_tap(ui::event::KeyCode::Escape, ui::event::Modifiers::empty());
    assert!(harness.pump_until_idle(60).idle);

    harness.resize(320.0, 200.0);
    harness.pump_frames(3, 16.6);
    harness.hover(2.0, 2.0);
    let small_tiles = treemap_tile_nodes(&harness);
    assert!(!small_tiles.is_empty());
    let st0 = &small_tiles[0];
    harness.hover(st0.x + st0.width * 0.5, st0.y + st0.height * 0.5);
    harness.pump_frames(2, 16.6);
    let small_hc_rect = harness
        .window()
        .node_geometry(hc_root)
        .expect("small hc geom")
        .world_rect;
    assert!(
        small_hc_rect.origin.x.0 >= 0.0 && small_hc_rect.right().0 <= 320.0,
        "small_hc_rect x out of 320 bounds: {small_hc_rect:?}, opacity={}, st0={st0:?}",
        hover_card_opacity(harness.window(), hc_root)
    );
    assert!(
        small_hc_rect.origin.y.0 >= 0.0 && small_hc_rect.bottom().0 <= 200.0,
        "small_hc_rect y out of 200 bounds: {small_hc_rect:?}, opacity={}",
        hover_card_opacity(harness.window(), hc_root)
    );
    assert_all_visible_tiles_untruncated(&harness);
    assert_not_blank(&harness.readback());
}

#[test]
fn dynamic_top_k_capacity_sweep_and_zero_truncation() {
    let coins: Vec<(&str, &str, &str, &str, &str, &str)> = (0..40)
        .map(|i| {
            let base: &'static str = match i {
                0 => "BTC",
                1 => "ETH",
                2 => "1000PEPE",
                3 => "FARTCOIN",
                4 => "SHIBAINU",
                5 => "SOL",
                _ => Box::leak(format!("ASSET{i:02}").into_boxed_str()),
            };
            let vol: &'static str = Box::leak(format!("{}", (50 - i) * 1_000_000).into_boxed_str());
            (base, "100", "105", vol, "-", "-")
        })
        .collect();

    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance],
        },
        move |_rt, services, _host| {
            let rig = build_multi_venue_rig(&coins);
            register_rig(services, &rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert!(harness.pump_until_idle(60).idle);

    let k_large = treemap_tile_nodes(&harness).len();
    assert!((20..=MAX_TILE_LIMIT).contains(&k_large));
    assert_all_visible_tiles_untruncated(&harness);
    assert_no_visible_text_overlap(harness.window());

    harness.resize(640.0, 400.0);
    harness.pump_frames(3, 16.6);
    let k_med = treemap_tile_nodes(&harness).len();
    assert_all_visible_tiles_untruncated(&harness);
    assert_no_visible_text_overlap(harness.window());

    harness.resize(320.0, 200.0);
    harness.pump_frames(3, 16.6);
    let k_small = treemap_tile_nodes(&harness).len();
    assert_all_visible_tiles_untruncated(&harness);
    assert_no_visible_text_overlap(harness.window());

    assert!(k_small < k_med && k_med <= k_large && k_large <= MAX_TILE_LIMIT);

    harness.resize(1280.0, 800.0);
    harness.pump_frames(3, 16.6);
    let k_restored = treemap_tile_nodes(&harness).len();
    assert_eq!(k_restored, k_large);
    assert_all_visible_tiles_untruncated(&harness);
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn workspace_sash_drag_pane_move_and_warm_restore_zero_network_fetch() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<VolumeHeatmapWidget>()
        .expect("register volume_heatmap");

    let heatmap_pane_id = PaneId::generate();
    let neighbor_pane_id = PaneId::generate();
    let cfg = VolumeHeatmapConfig {
        venues: vec![VenueId::Binance],
    };
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    let ws1_id = WorkspaceId::generate();
    let ws2_id = WorkspaceId::generate();

    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1_id.clone(),
                name: SmolStr::new_static("Split"),
                layout: WorkspaceLayout::Split {
                    orientation: SplitOrientation::Horizontal,
                    ratio: widget::persistence::SplitRatio::new(0.70).unwrap(),
                    head: Box::new(WorkspaceLayout::Pane {
                        pane: PaneSpec {
                            id: heatmap_pane_id.clone(),
                            content: PaneContentSpec::Widget {
                                widget_id: SmolStr::new_static("kytrix.volume_heatmap"),
                                config: Some(encoded),
                            },
                            follow_group: None,
                        },
                    }),
                    tail: Box::new(WorkspaceLayout::Pane {
                        pane: PaneSpec {
                            id: neighbor_pane_id.clone(),
                            content: PaneContentSpec::Empty,
                            follow_group: None,
                        },
                    }),
                },
            },
            WorkspaceEntry {
                id: ws2_id.clone(),
                name: SmolStr::new_static("Empty"),
                layout: WorkspaceLayout::single_empty_pane(),
            },
        ],
        widget_defaults: Default::default(),
    };

    let coins: Vec<(&str, &str, &str, &str, &str, &str)> = (0..30)
        .map(|i| {
            let base: &'static str = if i == 0 {
                "BTC"
            } else {
                Box::leak(format!("T{i:02}LONGSYM").into_boxed_str())
            };
            let vol: &'static str = Box::leak(format!("{}", (40 - i) * 1_000_000).into_boxed_str());
            (base, "100", "105", vol, "-", "-")
        })
        .collect();

    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| {
            let rig = build_multi_venue_rig(&coins);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.primary_pane = heatmap_pane_id.clone();
    harness.set_reduce_motion(true);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert!(harness.pump_until_idle(60).idle);

    let initial_tiles = treemap_tile_nodes(&harness);
    let initial_k = initial_tiles.len();
    let hc_root = find_hover_card_root(harness.window()).expect("hover card root");
    let btc_tile = initial_tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("btc tile");
    harness.hover(
        btc_tile.x + btc_tile.width * 0.5,
        btc_tile.y + btc_tile.height * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert!(hover_card_opacity(harness.window(), hc_root) > 0.9);

    let split_id = harness.manager.stage().tree().split_ids()[0];
    let sash = harness.manager.stage().sash_node(split_id).expect("sash");
    let sash_rect = harness.rect_of(sash);
    let sx = sash_rect.origin.x.0 + sash_rect.size.width.0 * 0.5;
    let sy = sash_rect.origin.y.0 + sash_rect.size.height.0 * 0.5;
    harness.drag((sx, sy), (360.0, sy), 4);
    harness.pump_frames(4, 16.6);

    assert!(
        hover_card_opacity(harness.window(), hc_root) < 0.05,
        "sash drag resize must immediately dismiss HoverCard"
    );
    let shrunk_tiles = treemap_tile_nodes(&harness);
    assert!(shrunk_tiles.len() <= initial_k);
    assert_all_visible_tiles_untruncated(&harness);

    let shrunk_btc = shrunk_tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("shrunk btc");
    harness.hover(
        shrunk_btc.x + shrunk_btc.width * 0.5,
        shrunk_btc.y + shrunk_btc.height * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert!(hover_card_opacity(harness.window(), hc_root) > 0.9);

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().swap_panes(
            &heatmap_pane_id,
            &neighbor_pane_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frames(4, 16.6);
    assert!(
        hover_card_opacity(harness.window(), hc_root) < 0.05,
        "pane move changing origin must immediately dismiss HoverCard"
    );

    let rig = rig_slot.lock().clone().expect("rig");
    let fetches_before_switch = rig.total_spot_fetches();
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws2_id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "BTC");

    let _unblock = rig.block_binance_guard();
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
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "BTC");
    assert_eq!(rig.total_spot_fetches(), fetches_before_switch);

    drop(_unblock);
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut env = StageEnv::new(window, reactive, &harness.registry, &harness.host);
        let _ = harness.manager.split_pane(
            &heatmap_pane_id,
            SplitOrientation::Vertical,
            SplitPlacement::After,
            &mut env,
        );
    }
    harness.pump_frames(4, 16.6);
    assert_all_visible_tiles_untruncated(&harness);
    assert_not_blank(&harness.readback());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn co_occurring_body_dirty_and_hover_move_opens_hover_card_immediately() {
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance],
        },
        move |_rt, services, _host| {
            let rig = build_multi_venue_rig(&[
                ("BTC", "60000", "64000", "200000000", "-", "-"),
                ("ETH", "3000", "3100", "60000000", "-", "-"),
            ]);
            register_rig(services, &rig);
        },
    );

    harness.set_reduce_motion(true);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert!(harness.pump_until_idle(60).idle);

    let hc_root = find_hover_card_root(harness.window()).expect("hover card root");
    assert!(hover_card_opacity(harness.window(), hc_root) < 0.05);

    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(900.0), px(600.0)),
        ui::math::ScaleFactor::ONE,
    );
    harness.pump_frame(16.6);

    let tiles = treemap_tile_nodes(&harness);
    let btc_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("btc tile");
    let pos = ui::math::LogicalPoint::new(
        px(btc_tile.x + btc_tile.width * 0.4),
        px(btc_tile.y + btc_tile.height * 0.4),
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: ui::event::Modifiers::empty(),
        },
    );
    harness.pump_frame(16.6);

    assert!(
        hover_card_opacity(harness.window(), hc_root) > 0.9,
        "HoverCard must open immediately when body_dirty and HoverTile/PointerMove coincide in the same poll_async drain"
    );
}
