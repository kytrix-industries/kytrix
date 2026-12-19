use std::{
    collections::{BTreeMap, VecDeque},
    convert::Infallible,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use config::{
    hub::VenuesSnapshot,
    schema::{
        BinanceSpotHttpOrigin, BinanceSpotWsOrigin, LongbridgeRegion, OkxRegion, VenueSettings,
    },
    secret::InMemorySecretStore,
};
use data_core::{
    address::EvmAddress,
    decimal::Decimal,
    download::BoxFuture,
    stream::{
        DataStream, StreamCloseReason, StreamEvent, StreamProducer, StreamState,
        data_stream_channel,
    },
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use futures::{SinkExt, StreamExt};
use http::{HeaderMap, Method, Request, Response};
use hyper::{
    body::{Body, Frame as HyperFrame, Incoming, SizeHint},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use market_model::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidHistoricalOrder, HyperliquidLedgerEvent, HyperliquidOpenOrder,
        HyperliquidPerpetualState, HyperliquidSpotPair, HyperliquidSpotState, HyperliquidUserFill,
        HyperliquidWalletUpdate,
    },
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookLevel, OrderBookSnapshot, OrderBookUpdate, StatisticsTimeFrame,
        StatsQuery, TakerVolumePoint, Ticker, TimeFrame,
    },
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionMarketRef, PredictionOrderBook, PredictionOrderBookUpdate,
        PredictionRange, PredictionSeries,
    },
    venue::{BINANCE_SPOT, CapabilityId, CapabilitySet, ScopeDescriptor, VenueId, VenueRoute},
};
use parking_lot::Mutex;
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
    proxy::router::{
        ProxyEndpoint, ProxyRule, ProxyTable, ResolvedProxy, RouteKey, SystemProxyProvider,
    },
    rtt::WsRttConfig,
    ws::WsMessage,
};
use url::Url;
use yawc::frame::{Frame, OpCode};

use crate::{
    adapter::{
        HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
        PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget,
    },
    catalog::CatalogStore,
    hub::MarketHub,
    ws_pool::{KeepaliveSpec, ReconnectPolicy, WsConnKey, WsConnectionPool, map_transport_error},
};

struct StubSysProxy {
    fp: AtomicU64,
    proxy: Mutex<ResolvedProxy>,
    resolve_calls: AtomicU32,
}

impl StubSysProxy {
    fn new(fp: u64) -> Self {
        Self {
            fp: AtomicU64::new(fp),
            proxy: Mutex::new(ResolvedProxy::Direct),
            resolve_calls: AtomicU32::new(0),
        }
    }

    fn set(&self, fp: u64, proxy: ResolvedProxy) {
        *self.proxy.lock() = proxy;
        self.fp.store(fp, Ordering::SeqCst);
    }

    fn resolve_calls(&self) -> u32 {
        self.resolve_calls.load(Ordering::Acquire)
    }
}

impl SystemProxyProvider for StubSysProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        self.resolve_calls.fetch_add(1, Ordering::AcqRel);
        Ok(self.proxy.lock().clone())
    }

    fn fingerprint(&self) -> u64 {
        self.fp.load(Ordering::Acquire)
    }
}

struct StubOrderBookFeed {
    snapshots: Mutex<VecDeque<Result<OrderBookSnapshot, MarketError>>>,
    next_stream: Mutex<Option<DataStream<OrderBookUpdate>>>,
}

impl StubOrderBookFeed {
    fn new() -> Self {
        Self {
            snapshots: Mutex::new(VecDeque::new()),
            next_stream: Mutex::new(None),
        }
    }

    fn push_snapshot(&self, snap: Result<OrderBookSnapshot, MarketError>) {
        self.snapshots.lock().push_back(snap);
    }

    fn set_stream(&self, stream: DataStream<OrderBookUpdate>) {
        *self.next_stream.lock() = Some(stream);
    }
}

struct FullStubAdapter {
    id: VenueId,
    fail_load: AtomicBool,
    delay_load: AtomicBool,
    ignore_cancel: AtomicBool,
    load_count: AtomicU32,
    disconnect_count: AtomicU32,
    call_count: AtomicU32,
    load_started_tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    load_release_rx: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    support_feeds: bool,
    ob_feed: StubOrderBookFeed,
    probe_target: Mutex<Option<VenueProbeTarget>>,
    proxy_changed_return: AtomicBool,
    proxy_changed_calls: AtomicU32,
    venue_config_reasons: Mutex<Vec<StreamCloseReason>>,
}

impl FullStubAdapter {
    fn new(id: VenueId, support_feeds: bool) -> Self {
        Self {
            id,
            fail_load: AtomicBool::new(false),
            delay_load: AtomicBool::new(false),
            ignore_cancel: AtomicBool::new(false),
            load_count: AtomicU32::new(0),
            disconnect_count: AtomicU32::new(0),
            call_count: AtomicU32::new(0),
            load_started_tx: Mutex::new(None),
            load_release_rx: Mutex::new(None),
            support_feeds,
            ob_feed: StubOrderBookFeed::new(),
            probe_target: Mutex::new(None),
            proxy_changed_return: AtomicBool::new(false),
            proxy_changed_calls: AtomicU32::new(0),
            venue_config_reasons: Mutex::new(Vec::new()),
        }
    }

    fn arm_load_gate(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        *self.load_started_tx.lock() = Some(started_tx);
        *self.load_release_rx.lock() = Some(release_rx);
        (started_rx, release_tx)
    }
}

fn sample_loaded_catalog(venue: VenueId, base: &'static str) -> LoadedCatalog {
    let route = VenueRoute::new_static(venue, BINANCE_SPOT);
    let instrument = Instrument::Spot {
        base: SmolStr::new_static(base),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let key = instrument.listing_key(route.clone());
    LoadedCatalog {
        scopes: vec![ScopeDescriptor {
            route,
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        listings: vec![ListingInfo {
            key,
            instrument,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTCUSDT"),
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::new(1, 4),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
        }],
    }
}

impl VenueAdapter for FullStubAdapter {
    fn venue_id(&self) -> VenueId {
        self.id
    }

    fn probe_target(&self, _ctx: &VenueContext) -> Option<VenueProbeTarget> {
        self.probe_target.lock().clone()
    }

    fn load_catalog<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        self.load_count.fetch_add(1, Ordering::Relaxed);
        let fail = self.fail_load.load(Ordering::Relaxed);
        let delay = self.delay_load.load(Ordering::Relaxed);
        let ignore_cancel = self.ignore_cancel.load(Ordering::Acquire);
        let started_tx = self.load_started_tx.lock().take();
        let release_rx = self.load_release_rx.lock().take();
        let venue = self.id;
        Box::pin(async move {
            if let Some(tx) = started_tx {
                let _ = tx.send(());
            }
            if let Some(rx) = release_rx {
                if ignore_cancel {
                    let _ = rx.await;
                } else {
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(MarketError::Cancelled),
                        _ = rx => {}
                    }
                }
            }
            if delay {
                tokio::select! {
                    _ = cancel.cancelled() => return Err(MarketError::Cancelled),
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
            }
            if fail {
                return Err(MarketError::Timeout);
            }
            Ok(sample_loaded_catalog(venue, "BTC"))
        })
    }

    fn disconnect(&self) {
        self.disconnect_count.fetch_add(1, Ordering::Relaxed);
    }

    fn on_proxy_changed(&self, _ctx: &VenueContext) -> bool {
        self.proxy_changed_calls.fetch_add(1, Ordering::AcqRel);
        self.proxy_changed_return.load(Ordering::Acquire)
    }

    fn on_venue_config_changed(&self, _ctx: &VenueContext, reason: StreamCloseReason) {
        self.venue_config_reasons.lock().push(reason);
    }

    fn supported_timeframes(&self, _route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        Ok(vec![TimeFrame::Minute1])
    }

    fn supported_adjustments(&self, _route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        Ok(vec![Adjustment::None])
    }

    fn order_book_depth(&self, _route: &VenueRoute) -> Result<u16, MarketError> {
        Ok(100)
    }

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter> {
        self.support_feeds.then_some(self)
    }

    fn perp_stats(&self) -> Option<&dyn PerpStatsAdapter> {
        self.support_feeds.then_some(self)
    }

    fn prediction_feed(&self) -> Option<&dyn PredictionAdapter> {
        self.support_feeds.then_some(self)
    }

    fn hyperliquid_wallet(&self) -> Option<&dyn HyperliquidWalletAdapter> {
        self.support_feeds.then_some(self)
    }
}

impl MarketFeedAdapter for FullStubAdapter {
    fn candles<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: CandleQuery,
    ) -> BoxFuture<'a, Result<Vec<Candle>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn subscribe_candles<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
        _timeframe: TimeFrame,
        _adjustment: Adjustment,
    ) -> BoxFuture<'a, Result<DataStream<Candle>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn order_book<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'a, Result<OrderBookSnapshot, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        let queued = self.ob_feed.snapshots.lock().pop_front();
        Box::pin(async move {
            match queued {
                Some(res) => res,
                None => Ok(OrderBookSnapshot {
                    listing,
                    sequence: 1,
                    timestamp: UnixMillis::ZERO,
                    bids: Vec::new(),
                    asks: Vec::new(),
                }),
            }
        })
    }

    fn subscribe_order_book<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'a, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        let queued = self.ob_feed.next_stream.lock().take();
        Box::pin(async move { Ok(queued.unwrap_or_else(|| data_stream_channel(4).1)) })
    }

    fn trades<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
        _limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MarketTrade>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn subscribe_trades<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<MarketTrade>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn subscribe_force_orders<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
    ) -> BoxFuture<'a, Result<DataStream<ForceOrder>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn ticker<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<Ticker, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            Ok(Ticker {
                listing,
                timestamp: UnixMillis::ZERO,
                monotonic_id: None,
                open: Decimal::ONE,
                high: None,
                low: None,
                last: Decimal::ONE,
                volume: Decimal::ZERO,
                quote_volume: None,
                mark_price: None,
                index_price: None,
            })
        })
    }

    fn all_tickers<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<Ticker>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn subscribe_ticker<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<Ticker>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }
}

impl PerpStatsAdapter for FullStubAdapter {
    fn open_interest<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn top_trader_account_ratio<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn top_trader_position_ratio<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn long_short_account_ratio<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn taker_volume<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }
}

impl PredictionAdapter for FullStubAdapter {
    fn prediction_events<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: PredictionEventsQuery,
    ) -> BoxFuture<'a, Result<PredictionEventsPage, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async {
            Ok(PredictionEventsPage {
                events: Vec::new(),
                categories: Vec::new(),
                next_cursor: None,
            })
        })
    }

    fn prediction_event<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        event: PredictionEventRef,
    ) -> BoxFuture<'a, Result<PredictionEventDetail, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            Ok(PredictionEventDetail {
                event,
                title: SmolStr::new_static("t"),
                markets: Vec::new(),
            })
        })
    }

    fn prediction_series<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _range: PredictionRange,
    ) -> BoxFuture<'a, Result<Vec<PredictionSeries>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn subscribe_prediction_series<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn prediction_order_book<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<PredictionOrderBook, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            Ok(PredictionOrderBook {
                leg,
                tick_size: Decimal::new(1, 3),
                bids: Vec::new(),
                asks: Vec::new(),
                last_trade_price: None,
                timestamp: UnixMillis::ZERO,
            })
        })
    }

    fn subscribe_prediction_order_book<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }
}

impl HyperliquidWalletAdapter for FullStubAdapter {
    fn spot_state<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
        _address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidSpotState, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(HyperliquidSpotState::default()) })
    }

    fn perpetual_state<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
        _address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidPerpetualState, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(HyperliquidPerpetualState::default()) })
    }

    fn spot_pairs<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidSpotPair>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn open_orders<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
        _address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidOpenOrder>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn historical_orders<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidHistoricalOrder>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn user_fills<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
        _aggregate_by_time: bool,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidUserFill>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn user_fills_by_time<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
        _start: UnixMillis,
        _end: UnixMillis,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidUserFill>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn user_ledger<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
        _start: UnixMillis,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidLedgerEvent>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn subscribe_user_fills<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn subscribe_user_ledger<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn subscribe_fast_contexts<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }
}

async fn spawn_ws_server(
    connections: Arc<AtomicU32>,
    fail_dial_on: Arc<AtomicU32>,
    drop_after_first_msg: Arc<AtomicBool>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let conns = Arc::clone(&connections);
            let fail_at = Arc::clone(&fail_dial_on);
            let drop_first = Arc::clone(&drop_after_first_msg);
            tokio::spawn(async move {
                let n = conns.fetch_add(1, Ordering::SeqCst) + 1;
                if fail_at.load(Ordering::SeqCst) == n {
                    return;
                }
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let drop_first = Arc::clone(&drop_first);
                            async move {
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                tokio::spawn(async move {
                                    let mut ws = fut.await.unwrap();
                                    while let Some(frame) = ws.next().await {
                                        match frame.opcode() {
                                            OpCode::Text | OpCode::Binary | OpCode::Pong => {
                                                let _ = ws.send(frame).await;
                                                if drop_first.swap(false, Ordering::SeqCst) {
                                                    let _ = ws
                                                        .send(Frame::close(
                                                            yawc::close::CloseCode::Normal,
                                                            [],
                                                        ))
                                                        .await;
                                                    break;
                                                }
                                            }
                                            OpCode::Ping => {}
                                            OpCode::Close | OpCode::Continuation => break,
                                        }
                                    }
                                });
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });
    addr
}

fn plaintext_transport(sys_fp: u64) -> (Arc<TransportHub>, Arc<StubSysProxy>) {
    let sys = Arc::new(StubSysProxy::new(sys_fp));
    let transport = Arc::new(TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        ProxyTable::default().with_default(ProxyRule::System),
        sys.clone(),
    ));
    (transport, sys)
}

async fn spawn_http_connect_proxy() -> (SocketAddr, Arc<AtomicU32>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connects = Arc::new(AtomicU32::new(0));
    let cancel = CancellationToken::new();
    let task_connects = Arc::clone(&connects);
    let task_cancel = cancel.clone();
    tokio::spawn(async move {
        loop {
            let mut client = tokio::select! {
                _ = task_cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            let cnt = Arc::clone(&task_connects);
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(512);
                let mut b = [0u8; 1];
                while client.read(&mut b).await.ok().is_some_and(|n| n == 1) {
                    buf.push(b[0]);
                    if buf.ends_with(b"\r\n\r\n") {
                        break;
                    }
                    if buf.len() > 8192 {
                        return;
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let Some((first_line, rest_headers)) = head.split_once("\r\n") else {
                    let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                    return;
                };
                if let Some(target) = first_line
                    .strip_prefix("CONNECT ")
                    .and_then(|r| r.split_ascii_whitespace().next())
                {
                    let Ok(mut upstream) = TcpStream::connect(target).await else {
                        let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                        return;
                    };
                    cnt.fetch_add(1, Ordering::AcqRel);
                    if client
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let _ = client.flush().await;
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                    return;
                }
                let mut parts = first_line.split_ascii_whitespace();
                let (Some(method), Some(uri), Some(version)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                    return;
                };
                let Some(after_scheme) = uri.strip_prefix("http://") else {
                    let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                    return;
                };
                let (authority, path) = match after_scheme.split_once('/') {
                    Some((auth, p)) => (auth, format!("/{p}")),
                    None => (after_scheme, "/".to_owned()),
                };
                let Ok(mut upstream) = TcpStream::connect(authority).await else {
                    let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                    return;
                };
                cnt.fetch_add(1, Ordering::AcqRel);
                let forwarded = format!("{method} {path} {version}\r\n{rest_headers}");
                if upstream.write_all(forwarded.as_bytes()).await.is_err() {
                    return;
                }
                let _ = upstream.flush().await;
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });
    (addr, connects, cancel)
}

async fn wait_watch<T>(
    rx: &mut watch::Receiver<T>,
    timeout: Duration,
    mut pred: impl FnMut(&T) -> bool,
) {
    let res = tokio::time::timeout(timeout, async {
        loop {
            if pred(&rx.borrow_and_update()) {
                return;
            }
            if rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await;
    assert!(res.is_ok(), "timed out waiting for watch condition");
}

async fn wait_cond(timeout: Duration, mut pred: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if pred() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for condition"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct BookState {
    sequence: u64,
    bids: BTreeMap<Decimal, Decimal>,
    asks: BTreeMap<Decimal, Decimal>,
}

impl BookState {
    fn from_snapshot(snap: OrderBookSnapshot) -> Self {
        let mut bids = BTreeMap::new();
        for lvl in snap.bids {
            if lvl.quantity > Decimal::ZERO {
                bids.insert(lvl.price, lvl.quantity);
            }
        }
        let mut asks = BTreeMap::new();
        for lvl in snap.asks {
            if lvl.quantity > Decimal::ZERO {
                asks.insert(lvl.price, lvl.quantity);
            }
        }
        Self {
            sequence: snap.sequence,
            bids,
            asks,
        }
    }

    fn apply_levels(book: &mut BTreeMap<Decimal, Decimal>, levels: &[OrderBookLevel]) {
        for lvl in levels {
            if lvl.quantity <= Decimal::ZERO {
                book.remove(&lvl.price);
            } else {
                book.insert(lvl.price, lvl.quantity);
            }
        }
    }

    fn apply_update(&mut self, update: &OrderBookUpdate) -> Result<bool, ()> {
        if update.is_snapshot {
            self.bids.clear();
            self.asks.clear();
            Self::apply_levels(&mut self.bids, &update.bids);
            Self::apply_levels(&mut self.asks, &update.asks);
            self.sequence = update.last_sequence;
            return Ok(true);
        }
        if update.last_sequence <= self.sequence {
            return Ok(false);
        }
        let contiguous = match update.previous_sequence {
            Some(prev) => prev == self.sequence,
            None => update.first_sequence <= self.sequence.saturating_add(1),
        };
        if !contiguous {
            return Err(());
        }
        Self::apply_levels(&mut self.bids, &update.bids);
        Self::apply_levels(&mut self.asks, &update.asks);
        self.sequence = update.last_sequence;
        Ok(true)
    }

    fn sorted_bids_desc(&self) -> Vec<OrderBookLevel> {
        self.bids
            .iter()
            .rev()
            .map(|(&price, &quantity)| OrderBookLevel { price, quantity })
            .collect()
    }

    fn sorted_asks_asc(&self) -> Vec<OrderBookLevel> {
        self.asks
            .iter()
            .map(|(&price, &quantity)| OrderBookLevel { price, quantity })
            .collect()
    }
}

#[test]
fn catalog_store_lock_free_arcswap_and_canonical_ordering() {
    let store = CatalogStore::default();
    let gen_rx = store.subscribe_generation();
    assert_eq!(*gen_rx.borrow(), 1);
    assert_eq!(store.snapshot().generation(), 1);
    assert!(store.snapshot().listings().is_empty());
    assert!(LoadedCatalog::default().listings.is_empty());

    let snap_v1 = store.snapshot();
    let g2 = store.replace_venue(
        VenueId::Polymarket,
        sample_loaded_catalog(VenueId::Polymarket, "POLY"),
    );
    assert_eq!(g2, 2);
    assert_eq!(*gen_rx.borrow(), 2);
    assert!(snap_v1.listings().is_empty());

    let g3 = store.replace_venue(
        VenueId::Binance,
        sample_loaded_catalog(VenueId::Binance, "BTC"),
    );
    assert_eq!(g3, 3);
    let snap_v3 = store.snapshot();
    assert_eq!(snap_v3.generation(), 3);
    assert_eq!(snap_v3.listings().len(), 2);
    assert_eq!(snap_v3.listings()[0].key.route.venue, VenueId::Binance);
    assert_eq!(snap_v3.listings()[1].key.route.venue, VenueId::Polymarket);
    assert_eq!(snap_v3.scopes()[0].route.venue, VenueId::Binance);
    assert_eq!(snap_v3.scopes()[1].route.venue, VenueId::Polymarket);

    let g4 = store.remove_venue(VenueId::Binance);
    assert_eq!(g4, 4);
    assert_eq!(snap_v3.listings().len(), 2);
    assert_eq!(store.snapshot().listings().len(), 1);
    assert_eq!(
        store.snapshot().listings()[0].key.route.venue,
        VenueId::Polymarket
    );

    let g5 = store.remove_venue(VenueId::Polymarket);
    assert_eq!(g5, 5);
    assert!(store.snapshot().listings().is_empty());
}

#[test]
fn reconnect_policy_and_transport_error_mapping() {
    let default_policy = ReconnectPolicy::default();
    assert_eq!(
        default_policy.delay_for_attempt(0),
        Duration::from_millis(250)
    );
    assert_eq!(
        default_policy.delay_for_attempt(1),
        Duration::from_millis(500)
    );
    assert_eq!(default_policy.delay_for_attempt(10), Duration::from_secs(8));
    assert!(default_policy.allows_attempt(100));

    let bounded = ReconnectPolicy {
        initial_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(40),
        max_attempts: Some(2),
    };
    assert_eq!(bounded.delay_for_attempt(0), Duration::from_millis(10));
    assert_eq!(bounded.delay_for_attempt(1), Duration::from_millis(20));
    assert_eq!(bounded.delay_for_attempt(2), Duration::from_millis(40));
    assert!(bounded.allows_attempt(0));
    assert!(bounded.allows_attempt(1));
    assert!(!bounded.allows_attempt(2));

    assert_eq!(
        map_transport_error(TransportError::Cancelled),
        MarketError::Cancelled
    );
    assert_eq!(
        map_transport_error(TransportError::Request {
            reason: SmolStr::new_static("to"),
            is_connect: false,
            is_timeout: true,
        }),
        MarketError::Timeout
    );
    assert!(matches!(
        map_transport_error(TransportError::ResponseRead {
            reason: SmolStr::new_static("io"),
        }),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
}

#[tokio::test]
async fn ws_pool_singleflight_dedup_and_concurrent_subscriber_fanout() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let conns = Arc::new(AtomicU32::new(0));
    let fail_dial_on = Arc::new(AtomicU32::new(0));
    let drop_first = Arc::new(AtomicBool::new(false));
    let addr = spawn_ws_server(
        Arc::clone(&conns),
        Arc::clone(&fail_dial_on),
        Arc::clone(&drop_first),
    )
    .await;

    let (transport, _) = plaintext_transport(11);
    let pool = Arc::new(WsConnectionPool::new(
        rt,
        Arc::clone(&transport),
        ReconnectPolicy::default(),
    ));
    let key = WsConnKey {
        venue: VenueId::Binance,
        scope: SmolStr::new_static("spot"),
        url: SmolStr::new(format!("ws://{addr}/ws")),
    };
    let route_key = RouteKey::new_static("venue:binance");
    let cancel = CancellationToken::new();

    let (r1, r2, r3, r4) = tokio::join!(
        pool.get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            None,
            &cancel
        ),
        pool.get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            None,
            &cancel
        ),
        pool.get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            None,
            &cancel
        ),
        pool.get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            None,
            &cancel
        ),
    );
    let s1 = r1.unwrap();
    let s2 = r2.unwrap();
    let s3 = r3.unwrap();
    let s4 = r4.unwrap();
    assert!(Arc::ptr_eq(&s1, &s2));
    assert!(Arc::ptr_eq(&s2, &s3));
    assert!(Arc::ptr_eq(&s3, &s4));
    assert_eq!(conns.load(Ordering::SeqCst), 1);
    assert_eq!(s1.key(), &key);
    let r = s1.active_route();
    assert_eq!(r.proxy, ResolvedProxy::Direct);
    assert!(r.rule_is_system);
    assert_eq!(r.route_generation, 1);
    assert_eq!(r.system_generation, 1);
    assert_eq!(r.os_fingerprint, 11);
    assert_eq!(pool.active_sessions(), 1);

    let mut sub_a = s1
        .subscribe(
            16,
            Some(WsMessage::Text(SmolStr::new_static("sub:a"))),
            Some(WsMessage::Text(SmolStr::new_static("unsub:a"))),
        )
        .unwrap();
    let mut sub_b = s1
        .subscribe(
            16,
            Some(WsMessage::Text(SmolStr::new_static("sub:b"))),
            None,
        )
        .unwrap();
    let dead_sub = s1.subscribe(4, None, None).unwrap();
    let (dead_stream, dead_guard) = dead_sub.into_parts();
    drop(dead_stream);

    s1.send(WsMessage::Text(SmolStr::new_static("tick:1")))
        .await
        .unwrap();
    s1.send(WsMessage::Binary(Bytes::from_static(b"bin:1")))
        .await
        .unwrap();

    let mut got_a_text = false;
    let mut got_a_bin = false;
    let mut got_b_text = false;
    let mut got_b_bin = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline
        && !(got_a_text && got_a_bin && got_b_text && got_b_bin)
    {
        if let Ok(Some(StreamEvent::Item(msg))) =
            tokio::time::timeout(Duration::from_millis(100), sub_a.stream_mut().recv()).await
        {
            match msg {
                WsMessage::Text(t) if t.as_str() == "tick:1" => got_a_text = true,
                WsMessage::Binary(b) if b.as_ref() == b"bin:1" => got_a_bin = true,
                _ => {}
            }
        }
        if let Ok(Some(StreamEvent::Item(msg))) =
            tokio::time::timeout(Duration::from_millis(100), sub_b.stream_mut().recv()).await
        {
            match msg {
                WsMessage::Text(t) if t.as_str() == "tick:1" => got_b_text = true,
                WsMessage::Binary(b) if b.as_ref() == b"bin:1" => got_b_bin = true,
                _ => {}
            }
        }
    }
    assert!(got_a_text && got_a_bin && got_b_text && got_b_bin);

    drop(dead_guard);
    let (mut stream_a, guard_a) = sub_a.into_parts();
    drop(guard_a);
    let _ = tokio::time::timeout(Duration::from_millis(50), stream_a.recv()).await;
    pool.close_all();
}

#[tokio::test]
async fn ws_pool_reconnect_resubscribe_commands_and_exhaustion() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let conns = Arc::new(AtomicU32::new(0));
    let fail_dial_on = Arc::new(AtomicU32::new(2));
    let drop_first = Arc::new(AtomicBool::new(true));
    let addr = spawn_ws_server(
        Arc::clone(&conns),
        Arc::clone(&fail_dial_on),
        Arc::clone(&drop_first),
    )
    .await;

    let (transport, _) = plaintext_transport(11);
    let pool = Arc::new(WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy {
            initial_delay: Duration::from_millis(15),
            max_delay: Duration::from_millis(30),
            max_attempts: Some(5),
        },
    ));
    let key = WsConnKey {
        venue: VenueId::Binance,
        scope: SmolStr::new_static("spot"),
        url: SmolStr::new(format!("ws://{addr}/ws")),
    };
    let route_key = RouteKey::new_static("venue:binance");
    let cancel = CancellationToken::new();

    let s1 = pool
        .get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            Some(KeepaliveSpec {
                interval: Duration::from_millis(40),
                send_while_active: false,
                payload: WsMessage::Text(SmolStr::new_static("ping")),
            }),
            &cancel,
        )
        .await
        .unwrap();

    let mut sub = s1
        .subscribe(
            16,
            Some(WsMessage::Text(SmolStr::new_static("sub:btc"))),
            Some(WsMessage::Text(SmolStr::new_static("unsub:btc"))),
        )
        .unwrap();

    let mut saw_gap = false;
    let mut saw_resub_echo = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !(saw_gap && saw_resub_echo) {
        if let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(500), sub.stream_mut().recv()).await
        {
            match ev {
                StreamEvent::GapDetected => saw_gap = true,
                StreamEvent::Item(WsMessage::Text(t)) if t.as_str() == "sub:btc" && saw_gap => {
                    saw_resub_echo = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_gap);
    assert!(saw_resub_echo);
    assert!(conns.load(Ordering::SeqCst) >= 3);

    s1.send(WsMessage::Binary(Bytes::from_static(b"bin")))
        .await
        .unwrap();
    s1.send(WsMessage::Ping(Bytes::from_static(b"p")))
        .await
        .unwrap();
    s1.send(WsMessage::Pong(Bytes::from_static(b"q")))
        .await
        .unwrap();
    assert_eq!(
        s1.send(WsMessage::Close).await,
        Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("cannot send raw close via send"),
        })
    );
    drop(sub);
    pool.close_all();

    let slow_recon_pool = WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy {
            initial_delay: Duration::from_secs(5),
            max_delay: Duration::from_secs(5),
            max_attempts: Some(3),
        },
    );
    let mut slow_metrics_rx = slow_recon_pool.subscribe_metrics();
    let addr_rec = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(true)),
    )
    .await;
    let rec_key = WsConnKey {
        url: SmolStr::new(format!("ws://{addr_rec}/ws")),
        ..key.clone()
    };
    let s_rec = slow_recon_pool
        .get_or_connect(rec_key, route_key.clone(), HeaderMap::new(), None, &cancel)
        .await
        .unwrap();
    let _ = s_rec
        .send(WsMessage::Text(SmolStr::new_static("trigger-drop")))
        .await;
    wait_watch(&mut slow_metrics_rx, Duration::from_secs(5), |snap| {
        snap.iter()
            .any(|m| m.state == WsConnectionState::Reconnecting)
    })
    .await;
    assert!(matches!(
        s_rec
            .send(WsMessage::Text(SmolStr::new_static("during-rec")))
            .await,
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));
    let sub_rec = s_rec.subscribe(4, None, None).unwrap();
    let (stream_rec, guard_rec) = sub_rec.into_parts();
    assert!(matches!(
        stream_rec.state(),
        StreamState::Connecting | StreamState::Reconnecting { .. }
    ));
    drop(guard_rec);
    drop(stream_rec);
    let _ = s_rec
        .send(WsMessage::Text(SmolStr::new_static("sync-unreg")))
        .await;
    s_rec.close();
    wait_watch(&mut slow_metrics_rx, Duration::from_secs(5), |snap| {
        snap.is_empty()
    })
    .await;

    let addr_rec_drop = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(true)),
    )
    .await;
    let s_rec_drop = slow_recon_pool
        .get_or_connect(
            WsConnKey {
                url: SmolStr::new(format!("ws://{addr_rec_drop}/ws")),
                ..key.clone()
            },
            route_key.clone(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let _ = s_rec_drop
        .send(WsMessage::Text(SmolStr::new_static("trigger-drop2")))
        .await;
    wait_watch(&mut slow_metrics_rx, Duration::from_secs(5), |snap| {
        snap.iter()
            .any(|m| m.state == WsConnectionState::Reconnecting)
    })
    .await;
    slow_recon_pool.close_all();
    drop(s_rec_drop);
    wait_watch(&mut slow_metrics_rx, Duration::from_secs(5), |snap| {
        snap.is_empty()
    })
    .await;

    let zero_retry_pool = WsConnectionPool::new(
        rt,
        Arc::clone(&transport),
        ReconnectPolicy {
            initial_delay: Duration::from_millis(5),
            max_delay: Duration::from_millis(5),
            max_attempts: Some(0),
        },
    );
    let addr_drop = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(true)),
    )
    .await;
    let s_drop = zero_retry_pool
        .get_or_connect(
            WsConnKey {
                url: SmolStr::new(format!("ws://{addr_drop}/ws")),
                ..key
            },
            route_key,
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut sub_drop = s_drop.subscribe(4, None, None).unwrap();
    let _ = s_drop
        .send(WsMessage::Text(SmolStr::new_static("drop-me")))
        .await;
    let mut saw_closed = false;
    let drop_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < drop_deadline {
        match tokio::time::timeout(Duration::from_secs(1), sub_drop.stream_mut().recv()).await {
            Ok(Some(StreamEvent::Status(StreamState::Closed(StreamCloseReason::Disconnected)))) => {
                saw_closed = true;
                break;
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => break,
        }
    }
    assert!(saw_closed);
    zero_retry_pool.close_all();
}

#[tokio::test]
async fn ws_pool_invalidation_errors_and_keepalive_rtt() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let drop_first = Arc::new(AtomicBool::new(false));
    let addr = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::clone(&drop_first),
    )
    .await;

    let (transport, sys) = plaintext_transport(11);
    let pool = WsConnectionPool::new(rt, Arc::clone(&transport), ReconnectPolicy::default())
        .with_rtt_config(WsRttConfig {
            probe_interval: Duration::from_millis(30),
            pong_timeout: Duration::from_millis(300),
            ..WsRttConfig::market_default()
        });
    let mut rx = pool.subscribe_metrics();
    let cancel = CancellationToken::new();
    let route_key = RouteKey::new_static("test");

    let key = WsConnKey {
        venue: VenueId::Binance,
        scope: SmolStr::new_static("spot"),
        url: SmolStr::new(format!("ws://{addr}/ws")),
    };

    let s1 = pool
        .get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();

    assert_eq!(
        pool.invalidate_stale_routes(transport.router()),
        market_model::venue::VenueMask::EMPTY
    );
    assert_eq!(pool.active_sessions(), 1);
    sys.set(
        99,
        ResolvedProxy::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: 18099,
            auth: None,
        }),
    );
    assert!(transport.router().refresh_system_proxy());
    assert_eq!(
        pool.invalidate_stale_routes(transport.router()),
        market_model::venue::VenueMask::single(VenueId::Binance)
    );
    assert_eq!(pool.active_sessions(), 0);
    assert!(s1.is_closed());
    assert_eq!(
        s1.subscribe(4, None, None).err(),
        Some(MarketError::ServiceClosed)
    );

    sys.set(100, ResolvedProxy::Direct);
    assert!(transport.router().refresh_system_proxy());
    let s2 = pool
        .get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    s2.close();
    let s2_reopened = pool
        .get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    assert!(!Arc::ptr_eq(&s2, &s2_reopened));
    assert!(!s2_reopened.is_closed());

    let _ = transport
        .router()
        .update_table(
            ProxyTable::default().with_default(ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: 18098,
                auth: None,
            })),
        );
    assert_eq!(
        pool.invalidate_stale_routes(transport.router()),
        market_model::venue::VenueMask::single(VenueId::Binance)
    );
    assert!(s2_reopened.is_closed());

    let _ = transport.router().update_table(ProxyTable::default());
    let s3 = pool
        .get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(
        pool.invalidate_venue_where(VenueId::Binance, StreamCloseReason::Authentication, |_| {
            true
        }),
        1
    );
    assert!(s3.is_closed());
    wait_watch(&mut rx, Duration::from_secs(3), |snap| snap.is_empty()).await;
    assert_eq!(
        s3.send(WsMessage::Text(SmolStr::new_static("after-close")))
            .await,
        Err(MarketError::ServiceClosed)
    );

    let bad_key = WsConnKey {
        venue: VenueId::Binance,
        scope: SmolStr::new_static("spot"),
        url: SmolStr::new_static(":::bad-url"),
    };
    assert!(matches!(
        pool.get_or_connect(bad_key, route_key.clone(), HeaderMap::new(), None, &cancel)
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);
    let dead_key = WsConnKey {
        venue: VenueId::Okx,
        scope: SmolStr::new_static("spot"),
        url: SmolStr::new(format!("ws://{closed_addr}/ws")),
    };
    assert!(matches!(
        pool.get_or_connect(dead_key, route_key.clone(), HeaderMap::new(), None, &cancel)
            .await,
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));
    assert_eq!(
        pool.invalidate_stale_routes(transport.router()),
        market_model::venue::VenueMask::EMPTY
    );

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    assert_eq!(
        pool.get_or_connect(
            key,
            route_key.clone(),
            HeaderMap::new(),
            None,
            &pre_cancelled
        )
        .await
        .err(),
        Some(MarketError::Cancelled)
    );

    let cases = [
        (VenueId::Binance, "spot", WsMessage::Pong(Bytes::new())),
        (
            VenueId::Okx,
            "spot",
            WsMessage::Text(SmolStr::new_static("pong")),
        ),
        (
            VenueId::Hyperliquid,
            "perp",
            WsMessage::Text(SmolStr::new_static("{\"channel\":\"pong\"}")),
        ),
        (
            VenueId::Longbridge,
            "us",
            WsMessage::Binary(Bytes::from_static(b"x")),
        ),
        (
            VenueId::Polymarket,
            "clob",
            WsMessage::Text(SmolStr::new_static("PONG")),
        ),
    ];

    for (venue, scope, payload) in cases {
        let venue_key = WsConnKey {
            venue,
            scope: SmolStr::new_static(scope),
            url: SmolStr::new(format!("ws://{addr}/ws")),
        };
        let _s = pool
            .get_or_connect(
                venue_key,
                route_key.clone(),
                HeaderMap::new(),
                Some(KeepaliveSpec {
                    interval: Duration::from_millis(15),
                    send_while_active: true,
                    payload,
                }),
                &cancel,
            )
            .await
            .unwrap();
    }

    wait_watch(&mut rx, Duration::from_secs(3), |snap| {
        snap.len() == 5 && snap.iter().all(|m| m.rtt_ms.is_some())
    })
    .await;
    let snap = rx.borrow().clone();
    assert_eq!(snap.len(), 5);
    assert!(snap.iter().all(|m| m.rtt_ms.is_some()));

    pool.upsert_external_metric(WsConnectionMetrics {
        id: SmolStr::new_static("external:test"),
        label: SmolStr::new_static("External"),
        short_label: SmolStr::new_static("EXT"),
        scope: SmolStr::new_static("test"),
        kind: WsMetricKind::ActiveStream,
        state: WsConnectionState::Connected,
        rtt_ms: Some(5),
        updated_at: UnixMillis::now(),
    });
    assert_eq!(rx.borrow().len(), 6);
    pool.remove_external_metric("external:test");
    pool.remove_external_metric("missing");
    assert_eq!(rx.borrow().len(), 5);

    pool.close_all();
    wait_watch(&mut rx, Duration::from_secs(3), |snap| snap.is_empty()).await;
    assert!(rx.borrow().is_empty());
}

#[tokio::test]
async fn market_hub_loading_state_machine_credentials_and_config_watch() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let (transport, _sys) = plaintext_transport(7);
    let (venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());

    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    let longbridge = Arc::new(FullStubAdapter::new(VenueId::Longbridge, false));

    let hub = Arc::new(MarketHub::new(
        rt.clone(),
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance.clone(), longbridge.clone()],
        ReconnectPolicy::default(),
    ));

    let _ = hub.context();
    assert_eq!(hub.venues(), vec![VenueId::Binance, VenueId::Longbridge]);
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);
    assert_eq!(hub.venue_state(VenueId::Okx), VenueLoadState::Unloaded);
    assert!(!hub.needs_credentials(VenueId::Binance));
    assert!(hub.needs_credentials(VenueId::Longbridge));
    let mut states_rx = hub.subscribe_states();
    let gen_rx = hub.subscribe_generation();
    let metrics_rx = hub.subscribe_ws_metrics();
    assert!(metrics_rx.borrow().is_empty());
    assert_eq!(*gen_rx.borrow(), 1);

    assert_eq!(
        hub.load(VenueId::Longbridge).await,
        Err(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
    assert_eq!(
        hub.venue_state(VenueId::Longbridge),
        VenueLoadState::Failed(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
    assert_eq!(
        hub.load(VenueId::Okx).await,
        Err(MarketError::VenueNotLoaded(VenueId::Okx))
    );

    assert!(!hub.is_loaded(VenueId::Binance));
    hub.load(VenueId::Binance).await.unwrap();
    assert!(hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loaded);
    assert_eq!(hub.snapshot().listings().len(), 1);
    assert_eq!(*gen_rx.borrow(), 2);
    assert!(
        states_rx
            .borrow()
            .iter()
            .any(|(v, s)| *v == VenueId::Binance && *s == VenueLoadState::Loaded)
    );

    binance.fail_load.store(true, Ordering::Relaxed);
    assert_eq!(hub.load(VenueId::Binance).await, Err(MarketError::Timeout));
    assert!(hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loaded);

    hub.disconnect(VenueId::Binance).await;
    assert!(!hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);
    assert!(hub.snapshot().listings().is_empty());

    assert_eq!(hub.load(VenueId::Binance).await, Err(MarketError::Timeout));
    assert!(!hub.is_loaded(VenueId::Binance));
    assert_eq!(
        hub.venue_state(VenueId::Binance),
        VenueLoadState::Failed(MarketError::Timeout)
    );

    binance.fail_load.store(false, Ordering::Relaxed);
    binance.delay_load.store(true, Ordering::Relaxed);
    let before_cancel_loads = binance.load_count.load(Ordering::Acquire);
    let hub_c = Arc::clone(&hub);
    let t1 = rt.spawn(async move { hub_c.load(VenueId::Binance).await });
    wait_watch(&mut states_rx, Duration::from_secs(3), |snap| {
        snap.iter()
            .any(|(v, s)| *v == VenueId::Binance && *s == VenueLoadState::Loading)
    })
    .await;
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loading);

    let hub_c2 = Arc::clone(&hub);
    let t2 = rt.spawn(async move { hub_c2.load(VenueId::Binance).await });
    wait_cond(Duration::from_secs(3), || {
        binance.load_count.load(Ordering::Acquire) >= before_cancel_loads + 2
    })
    .await;
    hub.cancel_load(VenueId::Binance);
    assert_eq!(t1.await.unwrap(), Err(MarketError::Cancelled));
    assert_eq!(t2.await.unwrap(), Err(MarketError::Cancelled));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);
    hub.cancel_load(VenueId::Okx);

    let drop_first = Arc::new(AtomicBool::new(false));
    let addr = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        drop_first,
    )
    .await;
    let session = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!session.is_closed());

    let _ = transport
        .router()
        .update_table(
            ProxyTable::default().with_default(ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: 18080,
                auth: None,
            })),
        );
    wait_cond(Duration::from_secs(3), || session.is_closed()).await;
    assert!(session.is_closed());

    let _ = transport.router().update_table(ProxyTable::default());
    let session_cred = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Longbridge,
                scope: SmolStr::new_static("us"),
                url: SmolStr::new(format!("ws://{addr}/ws")),
            },
            RouteKey::new_static("venue:longbridge"),
            HeaderMap::new(),
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let _ = venues_tx.send(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 2,
        longbridge_credentials_generation: 2,
    }));
    wait_cond(Duration::from_secs(3), || {
        !hub.needs_credentials(VenueId::Longbridge) && session_cred.is_closed()
    })
    .await;
    assert!(!hub.needs_credentials(VenueId::Longbridge));
    assert!(session_cred.is_closed());

    hub.load(VenueId::Longbridge).await.unwrap();
    assert_eq!(hub.venue_state(VenueId::Longbridge), VenueLoadState::Loaded);

    transport.lifecycle().cancel();
    tokio::task::yield_now().await;
}

#[tokio::test]
async fn market_hub_dispatch_all_ports_and_error_paths() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let (transport, _) = plaintext_transport(1);
    let (venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());
    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    let longbridge = Arc::new(FullStubAdapter::new(VenueId::Longbridge, false));

    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance, longbridge],
        ReconnectPolicy::default(),
    );
    let _keep_venues_tx = &venues_tx;

    let b_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let lb_route = VenueRoute::new_static(VenueId::Longbridge, "us");
    let okx_route = VenueRoute::new_static(VenueId::Okx, "spot");
    let key = ListingKey::new(b_route.clone(), "BTC/USDT");
    let lb_key = ListingKey::new(lb_route.clone(), "AAPL/USD");
    let okx_key = ListingKey::new(okx_route.clone(), "BTC/USDT");

    assert_eq!(
        hub.supported_timeframes(&b_route).unwrap(),
        vec![TimeFrame::Minute1]
    );
    assert_eq!(
        hub.supported_adjustments(&b_route).unwrap(),
        vec![Adjustment::None]
    );
    assert_eq!(hub.order_book_depth(&b_route).unwrap(), 100);
    assert_eq!(
        hub.supported_timeframes(&okx_route).err(),
        Some(MarketError::VenueNotLoaded(VenueId::Okx))
    );
    assert_eq!(
        hub.supported_adjustments(&okx_route).err(),
        Some(MarketError::VenueNotLoaded(VenueId::Okx))
    );
    assert_eq!(
        hub.order_book_depth(&okx_route).err(),
        Some(MarketError::VenueNotLoaded(VenueId::Okx))
    );

    hub.load(VenueId::Binance).await.unwrap();
    hub.load(VenueId::Longbridge).await.unwrap();

    let cq = CandleQuery {
        listing: key.clone(),
        timeframe: TimeFrame::Minute1,
        adjustment: Adjustment::None,
        start: None,
        end: None,
        limit: 10,
    };
    hub.candles(cq.clone()).await.unwrap();
    hub.subscribe_candles(key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    hub.order_book(key.clone(), 10).await.unwrap();
    hub.subscribe_order_book(key.clone(), 10).await.unwrap();
    hub.trades(key.clone(), 10).await.unwrap();
    hub.subscribe_trades(key.clone()).await.unwrap();
    hub.subscribe_force_orders(b_route.clone()).await.unwrap();
    hub.ticker(key.clone()).await.unwrap();
    hub.all_tickers(b_route.clone()).await.unwrap();
    hub.subscribe_ticker(key.clone()).await.unwrap();

    let sq = StatsQuery {
        listing: key,
        timeframe: StatisticsTimeFrame::Minute5,
        limit: 10,
    };
    hub.open_interest(sq.clone()).await.unwrap();
    hub.top_trader_account_ratio(sq.clone()).await.unwrap();
    hub.top_trader_position_ratio(sq.clone()).await.unwrap();
    hub.long_short_account_ratio(sq.clone()).await.unwrap();
    hub.taker_volume(sq.clone()).await.unwrap();

    let ev_ref = PredictionEventRef {
        route: b_route.clone(),
        event_id: SmolStr::new_static("e1"),
    };
    let leg_ref = PredictionLegRef {
        market: PredictionMarketRef {
            event: ev_ref.clone(),
            market_id: SmolStr::new_static("m1"),
        },
        leg_id: SmolStr::new_static("y"),
    };
    hub.prediction_events(PredictionEventsQuery {
        venue: VenueId::Binance,
        category: None,
        search: None,
        cursor: None,
        page_size: 10,
    })
    .await
    .unwrap();
    hub.prediction_event(ev_ref.clone()).await.unwrap();
    hub.prediction_series(ev_ref.clone(), vec![leg_ref.clone()], PredictionRange::All)
        .await
        .unwrap();
    hub.subscribe_prediction_series(ev_ref.clone(), vec![leg_ref.clone()])
        .await
        .unwrap();
    hub.prediction_order_book(ev_ref.clone(), vec![leg_ref.clone()], leg_ref.clone())
        .await
        .unwrap();
    hub.subscribe_prediction_order_book(ev_ref, vec![leg_ref.clone()], leg_ref)
        .await
        .unwrap();

    let addr = EvmAddress::from_bytes([1u8; 20]);
    hub.spot_state(b_route.clone(), addr).await.unwrap();
    hub.perpetual_state(b_route.clone(), addr).await.unwrap();
    hub.spot_pairs(b_route.clone()).await.unwrap();
    hub.open_orders(b_route.clone(), addr).await.unwrap();
    hub.historical_orders(vec![b_route.clone()], addr)
        .await
        .unwrap();
    hub.user_fills(vec![b_route.clone()], addr, false)
        .await
        .unwrap();
    hub.user_fills_by_time(
        vec![b_route.clone()],
        addr,
        UnixMillis::ZERO,
        UnixMillis::ZERO,
    )
    .await
    .unwrap();
    hub.user_ledger(vec![b_route.clone()], addr, UnixMillis::ZERO)
        .await
        .unwrap();
    hub.subscribe_user_fills(vec![b_route.clone()], addr)
        .await
        .unwrap();
    hub.subscribe_user_ledger(vec![b_route.clone()], addr)
        .await
        .unwrap();
    hub.subscribe_fast_contexts(vec![b_route]).await.unwrap();

    assert!(
        hub.candles(CandleQuery {
            listing: okx_key.clone(),
            ..cq
        })
        .await
        .is_err()
    );
    assert!(
        hub.subscribe_candles(okx_key.clone(), TimeFrame::Minute1, Adjustment::None)
            .await
            .is_err()
    );
    assert!(hub.order_book(okx_key.clone(), 10).await.is_err());
    assert!(hub.subscribe_order_book(okx_key.clone(), 10).await.is_err());
    assert!(hub.trades(okx_key.clone(), 10).await.is_err());
    assert!(hub.subscribe_trades(okx_key.clone()).await.is_err());
    assert!(hub.subscribe_force_orders(okx_route.clone()).await.is_err());
    assert!(hub.ticker(lb_key.clone()).await.is_err());
    assert!(hub.all_tickers(okx_route).await.is_err());
    assert!(hub.subscribe_ticker(okx_key.clone()).await.is_err());

    let okx_sq = StatsQuery {
        listing: okx_key,
        ..sq.clone()
    };
    assert!(
        hub.open_interest(StatsQuery {
            listing: lb_key,
            ..sq
        })
        .await
        .is_err()
    );
    assert!(hub.open_interest(okx_sq.clone()).await.is_err());
    assert!(hub.top_trader_account_ratio(okx_sq.clone()).await.is_err());
    assert!(hub.top_trader_position_ratio(okx_sq.clone()).await.is_err());
    assert!(hub.long_short_account_ratio(okx_sq.clone()).await.is_err());
    assert!(hub.taker_volume(okx_sq).await.is_err());

    let lb_ev = PredictionEventRef {
        route: lb_route.clone(),
        event_id: SmolStr::new_static("e"),
    };
    let lb_leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: lb_ev.clone(),
            market_id: SmolStr::new_static("m"),
        },
        leg_id: SmolStr::new_static("y"),
    };
    assert!(
        hub.prediction_events(PredictionEventsQuery {
            venue: VenueId::Okx,
            category: None,
            search: None,
            cursor: None,
            page_size: 10,
        })
        .await
        .is_err()
    );
    assert!(hub.prediction_event(lb_ev.clone()).await.is_err());
    assert!(
        hub.prediction_series(lb_ev.clone(), vec![lb_leg.clone()], PredictionRange::All)
            .await
            .is_err()
    );
    assert!(
        hub.subscribe_prediction_series(lb_ev.clone(), vec![lb_leg.clone()])
            .await
            .is_err()
    );
    assert!(
        hub.prediction_order_book(lb_ev.clone(), vec![lb_leg.clone()], lb_leg.clone())
            .await
            .is_err()
    );
    assert!(
        hub.subscribe_prediction_order_book(lb_ev, vec![lb_leg.clone()], lb_leg)
            .await
            .is_err()
    );

    assert!(hub.spot_state(lb_route.clone(), addr).await.is_err());
    assert!(hub.perpetual_state(lb_route.clone(), addr).await.is_err());
    assert!(hub.spot_pairs(lb_route.clone()).await.is_err());
    assert!(hub.open_orders(lb_route.clone(), addr).await.is_err());
    assert_eq!(
        hub.historical_orders(Vec::new(), addr).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
    assert!(
        hub.user_fills(vec![lb_route.clone()], addr, false)
            .await
            .is_err()
    );
    assert!(
        hub.user_fills_by_time(
            vec![lb_route.clone()],
            addr,
            UnixMillis::ZERO,
            UnixMillis::ZERO
        )
        .await
        .is_err()
    );
    assert!(
        hub.user_ledger(vec![lb_route.clone()], addr, UnixMillis::ZERO)
            .await
            .is_err()
    );
    assert!(
        hub.subscribe_user_fills(vec![lb_route.clone()], addr)
            .await
            .is_err()
    );
    assert!(
        hub.subscribe_user_ledger(vec![lb_route.clone()], addr)
            .await
            .is_err()
    );
    assert!(hub.subscribe_fast_contexts(vec![lb_route]).await.is_err());
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn orderbook_backpressure_gap_and_resync_recovery() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let (transport, _) = plaintext_transport(1);
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());
    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = ListingKey::new(route, "BTC/USDT");

    let initial_snap = OrderBookSnapshot {
        listing: listing.clone(),
        sequence: 10,
        timestamp: UnixMillis::ZERO,
        bids: vec![OrderBookLevel {
            price: Decimal::new(50_000, 0),
            quantity: Decimal::new(2, 0),
        }],
        asks: vec![OrderBookLevel {
            price: Decimal::new(50_010, 0),
            quantity: Decimal::new(1, 0),
        }],
    };
    let resync_snap = OrderBookSnapshot {
        listing: listing.clone(),
        sequence: 15,
        timestamp: UnixMillis::ZERO,
        bids: vec![OrderBookLevel {
            price: Decimal::new(50_005, 0),
            quantity: Decimal::new(3, 0),
        }],
        asks: vec![OrderBookLevel {
            price: Decimal::new(50_010, 0),
            quantity: Decimal::new(4, 0),
        }],
    };
    binance.ob_feed.push_snapshot(Ok(initial_snap));
    binance.ob_feed.push_snapshot(Ok(resync_snap));

    let (producer, stream): (StreamProducer<OrderBookUpdate>, DataStream<OrderBookUpdate>) =
        data_stream_channel(1);
    binance.ob_feed.set_stream(stream);

    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance],
        ReconnectPolicy::default(),
    );
    hub.load(VenueId::Binance).await.unwrap();

    let mut book = BookState::from_snapshot(hub.order_book(listing.clone(), 20).await.unwrap());
    assert_eq!(book.sequence, 10);
    let mut sub = hub.subscribe_order_book(listing.clone(), 20).await.unwrap();

    let delta_11 = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 11,
        last_sequence: 11,
        previous_sequence: Some(10),
        timestamp: UnixMillis::ZERO,
        bids: vec![OrderBookLevel {
            price: Decimal::new(50_000, 0),
            quantity: Decimal::ZERO,
        }],
        asks: vec![],
    };
    assert_eq!(
        producer.try_push(delta_11),
        data_core::stream::PushOutcome::Delivered
    );
    let delta_12 = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 12,
        last_sequence: 12,
        previous_sequence: Some(11),
        timestamp: UnixMillis::ZERO,
        bids: vec![],
        asks: vec![],
    };
    assert_eq!(
        producer.try_push(delta_12),
        data_core::stream::PushOutcome::BackpressureGap
    );

    let first_ev = sub.recv().await.unwrap();
    assert_eq!(first_ev, StreamEvent::GapDetected);
    book = BookState::from_snapshot(hub.order_book(listing.clone(), 20).await.unwrap());
    assert_eq!(book.sequence, 15);

    let stale_delta = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 11,
        last_sequence: 11,
        previous_sequence: Some(10),
        timestamp: UnixMillis::ZERO,
        bids: vec![OrderBookLevel {
            price: Decimal::new(49_000, 0),
            quantity: Decimal::new(9, 0),
        }],
        asks: vec![],
    };
    assert_eq!(book.apply_update(&stale_delta), Ok(false));

    let gap_delta = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 17,
        last_sequence: 17,
        previous_sequence: Some(16),
        timestamp: UnixMillis::ZERO,
        bids: vec![],
        asks: vec![],
    };
    assert_eq!(book.apply_update(&gap_delta), Err(()));

    let live_delta = OrderBookUpdate {
        listing,
        is_snapshot: false,
        first_sequence: 16,
        last_sequence: 16,
        previous_sequence: Some(15),
        timestamp: UnixMillis::ZERO,
        bids: vec![OrderBookLevel {
            price: Decimal::new(50_008, 0),
            quantity: Decimal::new(5, 0),
        }],
        asks: vec![OrderBookLevel {
            price: Decimal::new(50_010, 0),
            quantity: Decimal::ZERO,
        }],
    };
    assert_eq!(book.apply_update(&live_delta), Ok(true));
    assert_eq!(book.sequence, 16);
    assert_eq!(
        book.sorted_bids_desc(),
        vec![
            OrderBookLevel {
                price: Decimal::new(50_008, 0),
                quantity: Decimal::new(5, 0),
            },
            OrderBookLevel {
                price: Decimal::new(50_005, 0),
                quantity: Decimal::new(3, 0),
            },
        ]
    );
    assert!(book.sorted_asks_asc().is_empty());
    transport.lifecycle().cancel();
}

#[derive(Clone, Debug)]
enum CatalogOp {
    Replace(u8, u8),
    Remove(u8),
}

fn catalog_op_strategy() -> impl Strategy<Value = CatalogOp> {
    prop_oneof![
        (0u8..5, 0u8..3).prop_map(|(v, b)| CatalogOp::Replace(v, b)),
        (0u8..5).prop_map(CatalogOp::Remove),
    ]
}

#[derive(Clone, Debug)]
enum StreamMutation {
    Contiguous {
        bid_price: i64,
        bid_qty: i64,
        ask_price: i64,
        ask_qty: i64,
    },
    OutOfOrderStale {
        back_steps: u64,
        bid_price: i64,
        bid_qty: i64,
    },
    SequenceGap {
        skip: u64,
        bid_price: i64,
        bid_qty: i64,
    },
    TransportGap,
}

fn stream_mutation_strategy() -> impl Strategy<Value = StreamMutation> {
    prop_oneof![
        (100i64..120, 0i64..5, 130i64..150, 0i64..5).prop_map(
            |(bid_price, bid_qty, ask_price, ask_qty)| StreamMutation::Contiguous {
                bid_price,
                bid_qty,
                ask_price,
                ask_qty,
            }
        ),
        (1u64..4, 100i64..120, 1i64..5).prop_map(|(back_steps, bid_price, bid_qty)| {
            StreamMutation::OutOfOrderStale {
                back_steps,
                bid_price,
                bid_qty,
            }
        }),
        (2u64..5, 100i64..120, 1i64..5).prop_map(|(skip, bid_price, bid_qty)| {
            StreamMutation::SequenceGap {
                skip,
                bid_price,
                bid_qty,
            }
        }),
        Just(StreamMutation::TransportGap),
    ]
}

proptest! {
    #[test]
    fn proptest_reconnect_policy_bounds(
        initial_ms in 1u64..10_000,
        max_ms in 1u64..60_000,
        attempt in 0u32..32,
        max_attempts in prop::option::of(0u32..32),
    ) {
        let initial = Duration::from_millis(initial_ms);
        let max_delay = Duration::from_millis(max_ms.max(initial_ms));
        let policy = ReconnectPolicy {
            initial_delay: initial,
            max_delay,
            max_attempts,
        };
        let d0 = policy.delay_for_attempt(attempt);
        let d1 = policy.delay_for_attempt(attempt.saturating_add(1));
        prop_assert!(d0 >= initial);
        prop_assert!(d0 <= max_delay);
        prop_assert!(d1 >= d0);
        prop_assert!(d1 <= max_delay);
        match max_attempts {
            Some(limit) => prop_assert_eq!(policy.allows_attempt(attempt), attempt < limit),
            None => prop_assert!(policy.allows_attempt(attempt)),
        }
    }

    #[test]
    fn proptest_catalog_store_monotonic_generation_and_canonical_order(
        ops in prop::collection::vec(catalog_op_strategy(), 1..40),
    ) {
        let store = CatalogStore::new();
        let gen_rx = store.subscribe_generation();
        let mut expected_gen = 1u64;
        let mut present = [false; 5];

        for op in ops {
            let prev_snap = store.snapshot();
            let prev_count = prev_snap.listings().len();
            match op {
                CatalogOp::Replace(idx, base_idx) => {
                    let venue = VenueId::ALL[idx as usize];
                    let base = match base_idx {
                        0 => "BTC",
                        1 => "ETH",
                        _ => "SOL",
                    };
                    present[idx as usize] = true;
                    expected_gen += 1;
                    let next_gen = store.replace_venue(venue, sample_loaded_catalog(venue, base));
                    prop_assert_eq!(next_gen, expected_gen);
                }
                CatalogOp::Remove(idx) => {
                    let venue = VenueId::ALL[idx as usize];
                    present[idx as usize] = false;
                    expected_gen += 1;
                    let next_gen = store.remove_venue(venue);
                    prop_assert_eq!(next_gen, expected_gen);
                }
            }

            prop_assert_eq!(*gen_rx.borrow(), expected_gen);
            prop_assert_eq!(prev_snap.listings().len(), prev_count);
            let cur = store.snapshot();
            prop_assert_eq!(cur.generation(), expected_gen);
            let expected_len = present.iter().filter(|&&p| p).count();
            prop_assert_eq!(cur.listings().len(), expected_len);
            prop_assert_eq!(cur.scopes().len(), expected_len);

            let mut last_venue_pos: Option<usize> = None;
            for listing in cur.listings() {
                let pos = VenueId::ALL
                    .iter()
                    .position(|&v| v == listing.key.route.venue)
                    .unwrap();
                if let Some(prev) = last_venue_pos {
                    prop_assert!(pos > prev);
                }
                last_venue_pos = Some(pos);
            }
        }
    }

    #[test]
    fn proptest_orderbook_out_of_order_and_gap_resync_recovery(
        mutations in prop::collection::vec(stream_mutation_strategy(), 1..30),
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let handle = rt.handle().clone();
        rt.block_on(async move {
            let (transport, _) = plaintext_transport(1);
            let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
                settings: VenueSettings::default(),
                generation: 1,
                longbridge_credentials_generation: 1,
            }));
            let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());
            let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
            let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
            let listing = ListingKey::new(route, "BTC/USDT");

            let mut ref_book = BookState {
                sequence: 100,
                bids: BTreeMap::from([(Decimal::new(100, 0), Decimal::new(2, 0))]),
                asks: BTreeMap::from([(Decimal::new(140, 0), Decimal::new(3, 0))]),
            };
            binance.ob_feed.push_snapshot(Ok(OrderBookSnapshot {
                listing: listing.clone(),
                sequence: ref_book.sequence,
                timestamp: UnixMillis::ZERO,
                bids: ref_book.sorted_bids_desc(),
                asks: ref_book.sorted_asks_asc(),
            }));

            let (producer, stream) = data_stream_channel(64);
            binance.ob_feed.set_stream(stream);

            enum Action {
                Delta(OrderBookUpdate),
                Gap,
            }

            let mut actions = Vec::new();
            for m in mutations {
                match m {
                    StreamMutation::Contiguous {
                        bid_price,
                        bid_qty,
                        ask_price,
                        ask_qty,
                    } => {
                        let prev = ref_book.sequence;
                        let next = prev + 1;
                        let upd = OrderBookUpdate {
                            listing: listing.clone(),
                            is_snapshot: false,
                            first_sequence: next,
                            last_sequence: next,
                            previous_sequence: Some(prev),
                            timestamp: UnixMillis::ZERO,
                            bids: vec![OrderBookLevel {
                                price: Decimal::new(bid_price, 0),
                                quantity: Decimal::new(bid_qty, 0),
                            }],
                            asks: vec![OrderBookLevel {
                                price: Decimal::new(ask_price, 0),
                                quantity: Decimal::new(ask_qty, 0),
                            }],
                        };
                        assert_eq!(ref_book.apply_update(&upd), Ok(true));
                        actions.push(Action::Delta(upd));
                    }
                    StreamMutation::OutOfOrderStale {
                        back_steps,
                        bid_price,
                        bid_qty,
                    } => {
                        let stale_seq = ref_book.sequence.saturating_sub(back_steps).max(1);
                        let upd = OrderBookUpdate {
                            listing: listing.clone(),
                            is_snapshot: false,
                            first_sequence: stale_seq,
                            last_sequence: stale_seq,
                            previous_sequence: Some(stale_seq.saturating_sub(1)),
                            timestamp: UnixMillis::ZERO,
                            bids: vec![OrderBookLevel {
                                price: Decimal::new(bid_price, 0),
                                quantity: Decimal::new(bid_qty, 0),
                            }],
                            asks: vec![],
                        };
                        actions.push(Action::Delta(upd));
                    }
                    StreamMutation::SequenceGap {
                        skip,
                        bid_price,
                        bid_qty,
                    } => {
                        let next = ref_book.sequence + skip;
                        let upd = OrderBookUpdate {
                            listing: listing.clone(),
                            is_snapshot: false,
                            first_sequence: next,
                            last_sequence: next,
                            previous_sequence: Some(next - 1),
                            timestamp: UnixMillis::ZERO,
                            bids: vec![OrderBookLevel {
                                price: Decimal::new(bid_price, 0),
                                quantity: Decimal::new(bid_qty, 0),
                            }],
                            asks: vec![],
                        };
                        BookState::apply_levels(&mut ref_book.bids, &upd.bids);
                        ref_book.sequence = next;
                        binance.ob_feed.push_snapshot(Ok(OrderBookSnapshot {
                            listing: listing.clone(),
                            sequence: ref_book.sequence,
                            timestamp: UnixMillis::ZERO,
                            bids: ref_book.sorted_bids_desc(),
                            asks: ref_book.sorted_asks_asc(),
                        }));
                        actions.push(Action::Delta(upd));
                    }
                    StreamMutation::TransportGap => {
                        binance.ob_feed.push_snapshot(Ok(OrderBookSnapshot {
                            listing: listing.clone(),
                            sequence: ref_book.sequence,
                            timestamp: UnixMillis::ZERO,
                            bids: ref_book.sorted_bids_desc(),
                            asks: ref_book.sorted_asks_asc(),
                        }));
                        actions.push(Action::Gap);
                    }
                }
            }

            let hub = MarketHub::new(
                handle,
                Arc::clone(&transport),
                venues_rx,
                secrets,
                vec![binance],
                ReconnectPolicy::default(),
            );
            hub.load(VenueId::Binance).await.unwrap();

            let mut local = BookState::from_snapshot(hub.order_book(listing.clone(), 20).await.unwrap());
            let mut sub = hub.subscribe_order_book(listing.clone(), 20).await.unwrap();

            for action in actions {
                match action {
                    Action::Delta(upd) => {
                        assert_eq!(
                            producer.try_push(upd),
                            data_core::stream::PushOutcome::Delivered
                        );
                        let ev = sub.recv().await.unwrap();
                        if let StreamEvent::Item(delta) = ev
                            && local.apply_update(&delta).is_err()
                        {
                            local = BookState::from_snapshot(
                                hub.order_book(listing.clone(), 20).await.unwrap(),
                            );
                        }
                    }
                    Action::Gap => {
                        producer.mark_gap();
                        let ev = sub.recv().await.unwrap();
                        assert_eq!(ev, StreamEvent::GapDetected);
                        local = BookState::from_snapshot(
                            hub.order_book(listing.clone(), 20).await.unwrap(),
                        );
                    }
                }

                let bids = local.sorted_bids_desc();
                for w in bids.windows(2) {
                    assert!(w[0].price > w[1].price);
                }
                for lvl in &bids {
                    assert!(lvl.quantity > Decimal::ZERO);
                }
                let asks = local.sorted_asks_asc();
                for w in asks.windows(2) {
                    assert!(w[0].price < w[1].price);
                }
                for lvl in &asks {
                    assert!(lvl.quantity > Decimal::ZERO);
                }
            }

            assert_eq!(local, ref_book);
            transport.lifecycle().cancel();
        });
    }
}

#[test]
fn orderbook_duplicate_zero_qty_crossing_and_partial_overlap_sequences() {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = ListingKey::new(route, "BTC/USDT");

    let snap = OrderBookSnapshot {
        listing: listing.clone(),
        sequence: 100,
        timestamp: UnixMillis::ZERO,
        bids: vec![
            OrderBookLevel {
                price: Decimal::new(100, 0),
                quantity: Decimal::new(2, 0),
            },
            OrderBookLevel {
                price: Decimal::new(99, 0),
                quantity: Decimal::ZERO,
            },
        ],
        asks: vec![
            OrderBookLevel {
                price: Decimal::new(102, 0),
                quantity: Decimal::new(4, 0),
            },
            OrderBookLevel {
                price: Decimal::new(103, 0),
                quantity: Decimal::ZERO,
            },
        ],
    };
    let mut book = BookState::from_snapshot(snap);
    assert_eq!(book.sorted_bids_desc().len(), 1);
    assert_eq!(book.sorted_asks_asc().len(), 1);

    let duplicate_seq = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 100,
        last_sequence: 100,
        previous_sequence: Some(99),
        timestamp: UnixMillis::ZERO,
        bids: vec![OrderBookLevel {
            price: Decimal::new(105, 0),
            quantity: Decimal::new(9, 0),
        }],
        asks: Vec::new(),
    };
    assert_eq!(book.apply_update(&duplicate_seq), Ok(false));
    assert_eq!(book.sequence, 100);

    let overlap_and_zero_missing = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 100,
        last_sequence: 102,
        previous_sequence: None,
        timestamp: UnixMillis::ZERO,
        bids: vec![
            OrderBookLevel {
                price: Decimal::new(98, 0),
                quantity: Decimal::ZERO,
            },
            OrderBookLevel {
                price: Decimal::new(103, 0),
                quantity: Decimal::new(5, 0),
            },
        ],
        asks: vec![OrderBookLevel {
            price: Decimal::new(101, 0),
            quantity: Decimal::new(3, 0),
        }],
    };
    assert_eq!(book.apply_update(&overlap_and_zero_missing), Ok(true));
    assert_eq!(book.sequence, 102);

    let bids = book.sorted_bids_desc();
    let asks = book.sorted_asks_asc();
    assert_eq!(bids[0].price, Decimal::new(103, 0));
    assert_eq!(asks[0].price, Decimal::new(101, 0));
    assert!(bids[0].price > asks[0].price);

    let uncross_with_zero = OrderBookUpdate {
        listing,
        is_snapshot: false,
        first_sequence: 103,
        last_sequence: 103,
        previous_sequence: Some(102),
        timestamp: UnixMillis::ZERO,
        bids: vec![OrderBookLevel {
            price: Decimal::new(103, 0),
            quantity: Decimal::ZERO,
        }],
        asks: Vec::new(),
    };
    assert_eq!(book.apply_update(&uncross_with_zero), Ok(true));
    assert!(book.sorted_bids_desc()[0].price < book.sorted_asks_asc()[0].price);
}

async fn assert_all_data_endpoints_gated(
    hub: &MarketHub,
    b_route: &VenueRoute,
    hl_route: &VenueRoute,
    pm_route: &VenueRoute,
) {
    let b_key = ListingKey::new(b_route.clone(), "BTC/USDT");
    let cq = CandleQuery {
        listing: b_key.clone(),
        timeframe: TimeFrame::Minute1,
        adjustment: Adjustment::None,
        start: None,
        end: None,
        limit: 10,
    };
    assert_eq!(
        hub.candles(cq).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.subscribe_candles(b_key.clone(), TimeFrame::Minute1, Adjustment::None)
            .await
            .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.order_book(b_key.clone(), 10).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.subscribe_order_book(b_key.clone(), 10).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.trades(b_key.clone(), 10).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.subscribe_trades(b_key.clone()).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.subscribe_force_orders(b_route.clone()).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.ticker(b_key.clone()).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.all_tickers(b_route.clone()).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.subscribe_ticker(b_key.clone()).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );

    let sq = StatsQuery {
        listing: b_key,
        timeframe: StatisticsTimeFrame::Minute5,
        limit: 10,
    };
    assert_eq!(
        hub.open_interest(sq.clone()).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.top_trader_account_ratio(sq.clone()).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.top_trader_position_ratio(sq.clone()).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.long_short_account_ratio(sq.clone()).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );
    assert_eq!(
        hub.taker_volume(sq).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Binance))
    );

    let pm_ev = PredictionEventRef {
        route: pm_route.clone(),
        event_id: SmolStr::new_static("e1"),
    };
    let pm_leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: pm_ev.clone(),
            market_id: SmolStr::new_static("m1"),
        },
        leg_id: SmolStr::new_static("y"),
    };
    assert_eq!(
        hub.prediction_events(PredictionEventsQuery {
            venue: VenueId::Polymarket,
            category: None,
            search: None,
            cursor: None,
            page_size: 10,
        })
        .await
        .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Polymarket))
    );
    assert_eq!(
        hub.prediction_event(pm_ev.clone()).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Polymarket))
    );
    assert_eq!(
        hub.prediction_series(pm_ev.clone(), vec![pm_leg.clone()], PredictionRange::All)
            .await
            .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Polymarket))
    );
    assert_eq!(
        hub.subscribe_prediction_series(pm_ev.clone(), vec![pm_leg.clone()])
            .await
            .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Polymarket))
    );
    assert_eq!(
        hub.prediction_order_book(pm_ev.clone(), vec![pm_leg.clone()], pm_leg.clone())
            .await
            .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Polymarket))
    );
    assert_eq!(
        hub.subscribe_prediction_order_book(pm_ev, vec![pm_leg.clone()], pm_leg)
            .await
            .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Polymarket))
    );

    let addr = EvmAddress::from_bytes([7u8; 20]);
    assert_eq!(
        hub.spot_state(hl_route.clone(), addr).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
    assert_eq!(
        hub.perpetual_state(hl_route.clone(), addr).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
    assert_eq!(
        hub.spot_pairs(hl_route.clone()).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
    assert_eq!(
        hub.open_orders(hl_route.clone(), addr).await.err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
    assert_eq!(
        hub.historical_orders(vec![hl_route.clone()], addr)
            .await
            .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
    assert_eq!(
        hub.user_fills(vec![hl_route.clone()], addr, false)
            .await
            .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
    assert_eq!(
        hub.user_fills_by_time(
            vec![hl_route.clone()],
            addr,
            UnixMillis::ZERO,
            UnixMillis::ZERO
        )
        .await
        .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
    assert_eq!(
        hub.user_ledger(vec![hl_route.clone()], addr, UnixMillis::ZERO)
            .await
            .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
    assert_eq!(
        hub.subscribe_user_fills(vec![hl_route.clone()], addr)
            .await
            .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
    assert_eq!(
        hub.subscribe_user_ledger(vec![hl_route.clone()], addr)
            .await
            .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
    assert_eq!(
        hub.subscribe_fast_contexts(vec![hl_route.clone()])
            .await
            .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Hyperliquid))
    );
}

#[tokio::test]
async fn market_hub_unloaded_and_disconnected_hard_gate_blocks_all_endpoints() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let (transport, _) = plaintext_transport(1);
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());
    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    let hyperliquid = Arc::new(FullStubAdapter::new(VenueId::Hyperliquid, true));
    let polymarket = Arc::new(FullStubAdapter::new(VenueId::Polymarket, true));

    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance.clone(), hyperliquid.clone(), polymarket.clone()],
        ReconnectPolicy::default(),
    );

    let b_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, "core-perp");
    let pm_route = VenueRoute::new_static(VenueId::Polymarket, "predict");

    assert!(!hub.is_loaded(VenueId::Binance));
    assert!(!hub.is_loaded(VenueId::Hyperliquid));
    assert!(!hub.is_loaded(VenueId::Polymarket));

    assert_all_data_endpoints_gated(&hub, &b_route, &hl_route, &pm_route).await;
    assert_eq!(binance.call_count.load(Ordering::Acquire), 0);
    assert_eq!(hyperliquid.call_count.load(Ordering::Acquire), 0);
    assert_eq!(polymarket.call_count.load(Ordering::Acquire), 0);

    hub.load(VenueId::Binance).await.unwrap();
    hub.load(VenueId::Hyperliquid).await.unwrap();
    hub.load(VenueId::Polymarket).await.unwrap();
    assert!(hub.is_loaded(VenueId::Binance));
    assert!(hub.is_loaded(VenueId::Hyperliquid));
    assert!(hub.is_loaded(VenueId::Polymarket));

    let b_key = ListingKey::new(b_route.clone(), "BTC/USDT");
    hub.ticker(b_key.clone()).await.unwrap();
    let addr = EvmAddress::from_bytes([7u8; 20]);
    hub.spot_state(hl_route.clone(), addr).await.unwrap();
    hub.prediction_events(PredictionEventsQuery {
        venue: VenueId::Polymarket,
        category: None,
        search: None,
        cursor: None,
        page_size: 10,
    })
    .await
    .unwrap();
    assert!(binance.call_count.load(Ordering::Acquire) > 0);
    assert!(hyperliquid.call_count.load(Ordering::Acquire) > 0);
    assert!(polymarket.call_count.load(Ordering::Acquire) > 0);

    assert_eq!(
        hub.historical_orders(
            vec![
                hl_route.clone(),
                VenueRoute::new_static(VenueId::Okx, "swap")
            ],
            addr
        )
        .await
        .err(),
        Some(MarketError::VenueNotLoaded(VenueId::Okx))
    );

    hub.disconnect(VenueId::Binance).await;
    hub.disconnect(VenueId::Hyperliquid).await;
    hub.disconnect(VenueId::Polymarket).await;
    assert_eq!(binance.disconnect_count.load(Ordering::Acquire), 1);
    assert_eq!(hyperliquid.disconnect_count.load(Ordering::Acquire), 1);
    assert_eq!(polymarket.disconnect_count.load(Ordering::Acquire), 1);

    binance.call_count.store(0, Ordering::Release);
    hyperliquid.call_count.store(0, Ordering::Release);
    polymarket.call_count.store(0, Ordering::Release);

    assert_all_data_endpoints_gated(&hub, &b_route, &hl_route, &pm_route).await;
    assert_eq!(binance.call_count.load(Ordering::Acquire), 0);
    assert_eq!(hyperliquid.call_count.load(Ordering::Acquire), 0);
    assert_eq!(polymarket.call_count.load(Ordering::Acquire), 0);

    hub.load(VenueId::Binance).await.unwrap();
    assert!(hub.is_loaded(VenueId::Binance));
    hub.ticker(b_key).await.unwrap();
    assert_eq!(binance.call_count.load(Ordering::Acquire), 1);

    transport.lifecycle().cancel();
}

#[tokio::test]
async fn ws_pool_close_venue_and_disconnect_cleanup_preserves_other_venues_and_kytrix_ws() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let addr = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(false)),
    )
    .await;

    let (transport, _) = plaintext_transport(11);
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());
    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    let okx = Arc::new(FullStubAdapter::new(VenueId::Okx, true));

    let hub = MarketHub::new(
        rt.clone(),
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance.clone(), okx.clone()],
        ReconnectPolicy {
            initial_delay: Duration::from_secs(5),
            max_delay: Duration::from_secs(5),
            max_attempts: Some(3),
        },
    );
    let mut metrics_rx = hub.subscribe_ws_metrics();
    let mut states_rx = hub.subscribe_states();

    hub.ws_pool().upsert_external_metric(WsConnectionMetrics {
        id: SmolStr::new_static("kytrix:ws"),
        label: SmolStr::new_static("Kytrix Cloud"),
        short_label: SmolStr::new_static("KYT"),
        scope: SmolStr::new_static("ws"),
        kind: WsMetricKind::ActiveStream,
        state: WsConnectionState::Connected,
        rtt_ms: Some(12),
        updated_at: UnixMillis::now(),
    });

    hub.load(VenueId::Binance).await.unwrap();
    hub.load(VenueId::Okx).await.unwrap();

    let cancel = CancellationToken::new();
    let b_spot = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            Some(KeepaliveSpec {
                interval: Duration::from_millis(15),
                send_while_active: true,
                payload: WsMessage::Text(SmolStr::new_static("ping")),
            }),
            &cancel,
        )
        .await
        .unwrap();
    let b_perp = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("usd-m-perp"),
                url: SmolStr::new(format!("ws://{addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let okx_spot = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Okx,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{addr}/ws")),
            },
            RouteKey::new_static("venue:okx"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();

    let mut b_sub = b_spot.subscribe(8, None, None).unwrap();
    let mut okx_sub = okx_spot.subscribe(8, None, None).unwrap();

    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| m.id == "binance:spot")
            && snap.iter().any(|m| m.id == "binance:usd-m-perp")
            && snap.iter().any(|m| m.id == "okx:spot")
            && snap.iter().any(|m| m.id == "kytrix:ws")
    })
    .await;

    let epoch_before = hub.ws_pool().venue_epoch(VenueId::Binance);
    hub.disconnect(VenueId::Binance).await;

    assert_eq!(binance.disconnect_count.load(Ordering::Acquire), 1);
    assert_eq!(okx.disconnect_count.load(Ordering::Acquire), 0);
    assert!(!hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);
    assert!(hub.is_loaded(VenueId::Okx));
    assert_eq!(hub.venue_state(VenueId::Okx), VenueLoadState::Loaded);
    assert!(
        states_rx
            .borrow_and_update()
            .iter()
            .any(|(v, s)| *v == VenueId::Binance && *s == VenueLoadState::Unloaded)
    );
    assert!(
        hub.snapshot()
            .listings()
            .iter()
            .all(|l| l.key.route.venue == VenueId::Okx)
    );
    assert!(
        hub.snapshot()
            .scopes()
            .iter()
            .all(|s| s.route.venue == VenueId::Okx)
    );

    assert_eq!(
        hub.ws_pool().venue_epoch(VenueId::Binance),
        epoch_before + 1
    );
    assert!(b_spot.is_closed());
    assert!(b_perp.is_closed());
    assert!(!okx_spot.is_closed());
    assert_eq!(hub.ws_pool().active_sessions(), 1);

    let snap_after = metrics_rx.borrow_and_update().clone();
    assert!(!snap_after.iter().any(|m| m.id.starts_with("binance:")));
    assert!(snap_after.iter().any(|m| m.id == "okx:spot"));
    assert!(snap_after.iter().any(|m| m.id == "kytrix:ws"));

    let mut b_closed = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), b_sub.stream_mut().recv()).await {
            Ok(Some(StreamEvent::Status(StreamState::Closed(StreamCloseReason::Cancelled))))
            | Ok(None) => {
                b_closed = true;
                break;
            }
            Ok(Some(_)) => continue,
            Err(_) => break,
        }
    }
    assert!(b_closed);

    okx_spot
        .send(WsMessage::Text(SmolStr::new_static("okx:alive")))
        .await
        .unwrap();
    let mut saw_okx_echo = false;
    let okx_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < okx_deadline {
        if let Ok(Some(StreamEvent::Item(WsMessage::Text(msg)))) =
            tokio::time::timeout(Duration::from_millis(200), okx_sub.stream_mut().recv()).await
            && msg.as_str() == "okx:alive"
        {
            saw_okx_echo = true;
            break;
        }
    }
    assert!(saw_okx_echo);

    let dial_started = Arc::new(tokio::sync::Notify::new());
    let dial_release = Arc::new(tokio::sync::Notify::new());
    let delayed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let delayed_addr = delayed_listener.local_addr().unwrap();
    let dial_started_srv = Arc::clone(&dial_started);
    let dial_release_srv = Arc::clone(&dial_release);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = delayed_listener.accept().await else {
                break;
            };
            let started = Arc::clone(&dial_started_srv);
            let release = Arc::clone(&dial_release_srv);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let started = Arc::clone(&started);
                            let release = Arc::clone(&release);
                            async move {
                                started.notify_one();
                                release.notified().await;
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                tokio::spawn(async move {
                                    let _ws = fut.await;
                                });
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });

    let pool = Arc::clone(hub.ws_pool());
    let delayed_key = WsConnKey {
        venue: VenueId::Binance,
        scope: SmolStr::new_static("spot"),
        url: SmolStr::new(format!("ws://{delayed_addr}/ws")),
    };
    let pool_dial = Arc::clone(&pool);
    let key_dial = delayed_key.clone();
    let dial_task = rt.spawn(async move {
        pool_dial
            .get_or_connect(
                key_dial,
                RouteKey::new_static("venue:binance"),
                HeaderMap::new(),
                None,
                &CancellationToken::new(),
            )
            .await
    });
    let pool_waiter = Arc::clone(&pool);
    let key_waiter = delayed_key.clone();
    dial_started.notified().await;
    let waiter_task = rt.spawn(async move {
        pool_waiter
            .get_or_connect(
                key_waiter,
                RouteKey::new_static("venue:binance"),
                HeaderMap::new(),
                None,
                &CancellationToken::new(),
            )
            .await
    });
    tokio::task::yield_now().await;
    pool.close_venue(VenueId::Binance);
    dial_release.notify_waiters();

    assert_eq!(dial_task.await.unwrap().err(), Some(MarketError::Cancelled));
    assert_eq!(
        waiter_task.await.unwrap().err(),
        Some(MarketError::Cancelled)
    );

    let cancel_dial = CancellationToken::new();
    let dial_task2 = rt.spawn({
        let pool = Arc::clone(&pool);
        let key = delayed_key.clone();
        let cancel_dial = cancel_dial.clone();
        async move {
            pool.get_or_connect(
                key,
                RouteKey::new_static("venue:binance"),
                HeaderMap::new(),
                None,
                &cancel_dial,
            )
            .await
        }
    });
    dial_started.notified().await;
    cancel_dial.cancel();
    dial_release.notify_waiters();
    assert_eq!(
        dial_task2.await.unwrap().err(),
        Some(MarketError::Cancelled)
    );

    let reconnecting_addr = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(true)),
    )
    .await;
    let recon_session = pool
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{reconnecting_addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let _ = recon_session
        .send(WsMessage::Text(SmolStr::new_static("drop")))
        .await;
    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter()
            .any(|m| m.id == "binance:spot" && m.state == WsConnectionState::Reconnecting)
    })
    .await;
    pool.close_venue(VenueId::Binance);
    assert!(
        !metrics_rx
            .borrow_and_update()
            .iter()
            .any(|m| m.id.starts_with("binance:"))
    );

    transport.lifecycle().cancel();
}

#[tokio::test]
async fn market_hub_concurrent_load_and_disconnect_epoch_invalidation() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let (transport, _) = plaintext_transport(1);
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());
    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));

    let hub = Arc::new(MarketHub::new(
        rt.clone(),
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance.clone()],
        ReconnectPolicy::default(),
    ));

    let (started_rx, release_tx) = binance.arm_load_gate();
    let hub_task = Arc::clone(&hub);
    let load_task = rt.spawn(async move { hub_task.load(VenueId::Binance).await });
    started_rx.await.unwrap();
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loading);

    hub.disconnect(VenueId::Binance).await;
    let _ = release_tx.send(());
    assert_eq!(load_task.await.unwrap(), Err(MarketError::Cancelled));
    assert!(!hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);
    assert!(hub.snapshot().listings().is_empty());

    binance.ignore_cancel.store(true, Ordering::Release);
    let (started_rx2, release_tx2) = binance.arm_load_gate();
    let hub_task2 = Arc::clone(&hub);
    let load_task2 = rt.spawn(async move { hub_task2.load(VenueId::Binance).await });
    started_rx2.await.unwrap();

    hub.disconnect(VenueId::Binance).await;
    let _ = release_tx2.send(());
    assert_eq!(load_task2.await.unwrap(), Err(MarketError::Cancelled));
    assert!(!hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);
    assert!(hub.snapshot().listings().is_empty());

    hub.disconnect(VenueId::Okx).await;
    assert!(!hub.is_loaded(VenueId::Okx));
    assert_eq!(hub.venue_state(VenueId::Okx), VenueLoadState::Unloaded);

    transport.lifecycle().cancel();
}

#[tokio::test]
async fn market_hub_refresh_failure_and_cancel_preserve_loaded_state() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let (transport, _) = plaintext_transport(1);
    let (venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());
    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    let longbridge = Arc::new(FullStubAdapter::new(VenueId::Longbridge, false));

    let hub = Arc::new(MarketHub::new(
        rt.clone(),
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance.clone(), longbridge],
        ReconnectPolicy::default(),
    ));

    hub.load(VenueId::Binance).await.unwrap();
    hub.load(VenueId::Longbridge).await.unwrap();
    assert!(hub.is_loaded(VenueId::Binance));
    assert!(hub.is_loaded(VenueId::Longbridge));
    assert_eq!(hub.snapshot().listings().len(), 2);

    let (started_rx, release_tx) = binance.arm_load_gate();
    let hub_refresh = Arc::clone(&hub);
    let refresh_task = rt.spawn(async move { hub_refresh.load(VenueId::Binance).await });
    started_rx.await.unwrap();
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loading);
    assert!(hub.is_loaded(VenueId::Binance));

    let b_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    hub.ticker(ListingKey::new(b_route.clone(), "BTC/USDT"))
        .await
        .unwrap();

    hub.cancel_load(VenueId::Binance);
    let _ = release_tx.send(());
    assert_eq!(refresh_task.await.unwrap(), Err(MarketError::Cancelled));
    assert!(hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loaded);
    assert_eq!(hub.snapshot().listings().len(), 2);

    binance.fail_load.store(true, Ordering::Release);
    assert_eq!(hub.load(VenueId::Binance).await, Err(MarketError::Timeout));
    assert!(hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loaded);
    assert_eq!(hub.snapshot().listings().len(), 2);
    hub.ticker(ListingKey::new(b_route, "BTC/USDT"))
        .await
        .unwrap();

    let _ = venues_tx.send(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_has_credentials: false,
            ..VenueSettings::default()
        },
        generation: 2,
        longbridge_credentials_generation: 2,
    }));
    wait_cond(Duration::from_secs(3), || {
        hub.needs_credentials(VenueId::Longbridge)
    })
    .await;
    assert_eq!(
        hub.load(VenueId::Longbridge).await,
        Err(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
    assert!(hub.is_loaded(VenueId::Longbridge));
    assert_eq!(hub.venue_state(VenueId::Longbridge), VenueLoadState::Loaded);

    transport.lifecycle().cancel();
}

#[tokio::test]
async fn market_hub_and_catalog_store_watch_reflect_updates_without_prior_subscriber() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let (transport, _) = plaintext_transport(1);
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());
    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));

    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance],
        ReconnectPolicy::default(),
    );

    hub.load(VenueId::Binance).await.unwrap();
    assert!(hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loaded);

    let late_states_rx = hub.subscribe_states();
    let late_state = late_states_rx
        .borrow()
        .iter()
        .find(|(v, _)| *v == VenueId::Binance)
        .map(|(_, s)| s.clone());
    assert_eq!(late_state, Some(VenueLoadState::Loaded));

    let expected_gen = hub.snapshot().generation();
    let late_gen_rx = hub.subscribe_generation();
    assert_eq!(*late_gen_rx.borrow(), expected_gen);

    drop(late_states_rx);
    drop(late_gen_rx);

    hub.disconnect(VenueId::Binance).await;
    assert!(!hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);

    let post_drop_states_rx = hub.subscribe_states();
    let post_drop_state = post_drop_states_rx
        .borrow()
        .iter()
        .find(|(v, _)| *v == VenueId::Binance)
        .map(|(_, s)| s.clone());
    assert_eq!(post_drop_state, Some(VenueLoadState::Unloaded));

    let expected_gen_after = hub.snapshot().generation();
    let post_drop_gen_rx = hub.subscribe_generation();
    assert_eq!(*post_drop_gen_rx.borrow(), expected_gen_after);

    let store = CatalogStore::new();
    let g1 = store.replace_venue(
        VenueId::Binance,
        sample_loaded_catalog(VenueId::Binance, "BTC"),
    );
    assert_eq!(*store.subscribe_generation().borrow(), g1);
    let g2 = store.remove_venue(VenueId::Binance);
    assert_eq!(*store.subscribe_generation().borrow(), g2);

    transport.lifecycle().cancel();
}

#[tokio::test]
async fn market_hub_superseded_load_does_not_overwrite_later_loaded_state() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let (transport, _) = plaintext_transport(1);
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());
    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));

    let hub = Arc::new(MarketHub::new(
        rt.clone(),
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance.clone()],
        ReconnectPolicy::default(),
    ));

    let (started_rx, release_tx) = binance.arm_load_gate();
    let hub_first = Arc::clone(&hub);
    let first_task = rt.spawn(async move { hub_first.load(VenueId::Binance).await });
    started_rx.await.unwrap();

    assert_eq!(hub.load(VenueId::Binance).await, Ok(()));
    assert!(hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loaded);

    let _ = release_tx.send(());
    assert_eq!(first_task.await.unwrap(), Err(MarketError::Cancelled));

    assert!(hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loaded);
    assert_eq!(hub.snapshot().listings().len(), 1);

    hub.disconnect(VenueId::Binance).await;

    binance.ignore_cancel.store(true, Ordering::Release);
    binance.fail_load.store(true, Ordering::Release);
    let (started_rx2, release_tx2) = binance.arm_load_gate();
    let hub_first2 = Arc::clone(&hub);
    let first_task2 = rt.spawn(async move { hub_first2.load(VenueId::Binance).await });
    started_rx2.await.unwrap();

    binance.ignore_cancel.store(false, Ordering::Release);
    binance.fail_load.store(false, Ordering::Release);
    assert_eq!(hub.load(VenueId::Binance).await, Ok(()));

    let _ = release_tx2.send(());
    assert_eq!(first_task2.await.unwrap(), Err(MarketError::Timeout));

    assert!(hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loaded);
    assert_eq!(hub.snapshot().listings().len(), 1);

    transport.lifecycle().cancel();
}

#[tokio::test]
async fn market_hub_and_ws_pool_concurrent_load_disconnect_cancel_refresh_storm() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let addr = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(false)),
    )
    .await;

    let (transport, _) = plaintext_transport(1);
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());
    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    let okx = Arc::new(FullStubAdapter::new(VenueId::Okx, true));

    let hub = Arc::new(MarketHub::new(
        rt.clone(),
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance.clone(), okx],
        ReconnectPolicy {
            initial_delay: Duration::from_millis(20),
            max_delay: Duration::from_millis(40),
            max_attempts: Some(3),
        },
    ));
    let metrics_rx = hub.subscribe_ws_metrics();

    hub.ws_pool().upsert_external_metric(WsConnectionMetrics {
        id: SmolStr::new_static("kytrix:ws"),
        label: SmolStr::new_static("Kytrix Cloud"),
        short_label: SmolStr::new_static("KYT"),
        scope: SmolStr::new_static("ws"),
        kind: WsMetricKind::ActiveStream,
        state: WsConnectionState::Connected,
        rtt_ms: Some(9),
        updated_at: UnixMillis::now(),
    });
    hub.load(VenueId::Okx).await.unwrap();
    let okx_session = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Okx,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{addr}/ws")),
            },
            RouteKey::new_static("venue:okx"),
            HeaderMap::new(),
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();

    wait_watch(&mut metrics_rx.clone(), Duration::from_secs(3), |snap| {
        snap.iter().any(|m| m.id == "okx:spot") && snap.iter().any(|m| m.id == "kytrix:ws")
    })
    .await;

    for _round in 0..16u64 {
        let mut tasks = Vec::new();
        for worker in 0..4usize {
            let hub_w = Arc::clone(&hub);
            let ws_url = SmolStr::new(format!("ws://{addr}/ws"));
            tasks.push(rt.spawn(async move {
                match worker {
                    0 => {
                        let _ = hub_w.load(VenueId::Binance).await;
                    }
                    1 => {
                        let _ = hub_w.load(VenueId::Binance).await;
                        hub_w.cancel_load(VenueId::Binance);
                    }
                    2 => {
                        let _ = hub_w
                            .ws_pool()
                            .get_or_connect(
                                WsConnKey {
                                    venue: VenueId::Binance,
                                    scope: SmolStr::new_static("spot"),
                                    url: ws_url,
                                },
                                RouteKey::new_static("venue:binance"),
                                HeaderMap::new(),
                                None,
                                &CancellationToken::new(),
                            )
                            .await;
                    }
                    _ => {
                        tokio::task::yield_now().await;
                        hub_w.disconnect(VenueId::Binance).await;
                    }
                }
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
    }

    hub.disconnect(VenueId::Binance).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert!(!hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);
    assert!(
        hub.snapshot()
            .listings()
            .iter()
            .all(|l| l.key.route.venue == VenueId::Okx)
    );
    assert!(
        hub.snapshot()
            .scopes()
            .iter()
            .all(|s| s.route.venue == VenueId::Okx)
    );
    assert!(hub.is_loaded(VenueId::Okx));
    assert!(!okx_session.is_closed());

    let final_metrics = metrics_rx.borrow().clone();
    assert!(!final_metrics.iter().any(|m| m.id.starts_with("binance:")));
    assert!(final_metrics.iter().any(|m| m.id == "okx:spot"));
    assert!(final_metrics.iter().any(|m| m.id == "kytrix:ws"));

    transport.lifecycle().cancel();
}

struct EmptyBody;

impl Body for EmptyBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<HyperFrame<Self::Data>, Self::Error>>> {
        Poll::Ready(None)
    }

    fn is_end_stream(&self) -> bool {
        true
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(0)
    }
}

#[derive(Clone, Copy)]
enum TestWsMode {
    HighRateAutoPong { tick_interval: Duration },
    DropPingWhileStreaming { tick_interval: Duration },
    PongOnceThenSilent,
    PushFakePongsOnly,
}

struct ProbeTestServer {
    addr: SocketAddr,
    ws_conns: Arc<AtomicU32>,
    head_count: Arc<AtomicU32>,
    client_text_count: Arc<AtomicU32>,
    head_fail: Arc<AtomicBool>,
    shutdown: CancellationToken,
}

impl Drop for ProbeTestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn spawn_probe_test_server(mode: TestWsMode, head_delay: Duration) -> ProbeTestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_conns = Arc::new(AtomicU32::new(0));
    let head_count = Arc::new(AtomicU32::new(0));
    let client_text_count = Arc::new(AtomicU32::new(0));
    let head_fail = Arc::new(AtomicBool::new(false));
    let shutdown = CancellationToken::new();

    let ws_conns_srv = Arc::clone(&ws_conns);
    let head_count_srv = Arc::clone(&head_count);
    let client_text_srv = Arc::clone(&client_text_count);
    let head_fail_srv = Arc::clone(&head_fail);
    let shutdown_srv = shutdown.clone();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = shutdown_srv.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else {
                        break;
                    };
                    let ws_conns = Arc::clone(&ws_conns_srv);
                    let head_count = Arc::clone(&head_count_srv);
                    let client_text = Arc::clone(&client_text_srv);
                    let head_fail = Arc::clone(&head_fail_srv);
                    let shutdown = shutdown_srv.clone();
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let _ = http1::Builder::new()
                            .serve_connection(
                                io,
                                service_fn(move |mut req: Request<Incoming>| {
                                    let ws_conns = Arc::clone(&ws_conns);
                                    let head_count = Arc::clone(&head_count);
                                    let client_text = Arc::clone(&client_text);
                                    let head_fail = Arc::clone(&head_fail);
                                    let shutdown = shutdown.clone();
                                    async move {
                                        if req.method() == Method::HEAD {
                                            head_count.fetch_add(1, Ordering::SeqCst);
                                            if !head_delay.is_zero() {
                                                tokio::select! {
                                                    biased;
                                                    _ = shutdown.cancelled() => {}
                                                    _ = tokio::time::sleep(head_delay) => {}
                                                }
                                            }
                                            if head_fail.load(Ordering::Acquire) {
                                                return Err(std::io::Error::other(
                                                    "forced probe failure",
                                                ));
                                            }
                                            return Ok::<_, std::io::Error>(Response::new(EmptyBody));
                                        }
                                        let conn_idx = ws_conns.fetch_add(1, Ordering::SeqCst) + 1;
                                        let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                        tokio::spawn(async move {
                                            let Ok(mut ws) = fut.await else {
                                                return;
                                            };
                                            match mode {
                                                TestWsMode::HighRateAutoPong { tick_interval } => {
                                                    let mut interval = tokio::time::interval(tick_interval);
                                                    loop {
                                                        tokio::select! {
                                                            biased;
                                                            _ = shutdown.cancelled() => break,
                                                            _ = interval.tick() => {
                                                                if ws.send(Frame::text("tick")).await.is_err() {
                                                                    break;
                                                                }
                                                            }
                                                            next = ws.next() => {
                                                                match next {
                                                                    Some(frame) if frame.opcode() == OpCode::Text => {
                                                                        client_text.fetch_add(1, Ordering::SeqCst);
                                                                    }
                                                                    Some(frame) if frame.opcode() == OpCode::Close => break,
                                                                    Some(_) => {}
                                                                    None => break,
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                TestWsMode::DropPingWhileStreaming { tick_interval } => {
                                                    let mut interval = tokio::time::interval(tick_interval);
                                                    loop {
                                                        tokio::select! {
                                                            biased;
                                                            _ = shutdown.cancelled() => break,
                                                            _ = interval.tick() => {
                                                                if ws.send(Frame::text("tick")).await.is_err() {
                                                                    break;
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                TestWsMode::PongOnceThenSilent => {
                                                    if conn_idx == 1 {
                                                        loop {
                                                            tokio::select! {
                                                                biased;
                                                                _ = shutdown.cancelled() => return,
                                                                next = ws.next() => {
                                                                    match next {
                                                                        Some(frame) if frame.opcode() == OpCode::Ping => {
                                                                            let _ = ws.flush().await;
                                                                            break;
                                                                        }
                                                                        Some(frame) if frame.opcode() == OpCode::Close => return,
                                                                        Some(_) => {}
                                                                        None => return,
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        shutdown.cancelled().await;
                                                    } else {
                                                        loop {
                                                            tokio::select! {
                                                                biased;
                                                                _ = shutdown.cancelled() => break,
                                                                next = ws.next() => {
                                                                    match next {
                                                                        Some(frame) if frame.opcode() == OpCode::Close => break,
                                                                        Some(_) => {}
                                                                        None => break,
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                TestWsMode::PushFakePongsOnly => {
                                                    let mut interval = tokio::time::interval(Duration::from_millis(12));
                                                    let mut step = 0u8;
                                                    loop {
                                                        tokio::select! {
                                                            biased;
                                                            _ = shutdown.cancelled() => break,
                                                            _ = interval.tick() => {
                                                                let frame = match step % 4 {
                                                                    0 => Frame::text("pong"),
                                                                    1 => Frame::text("{\"channel\":\"pong\"}"),
                                                                    2 => Frame::text("PONG"),
                                                                    _ => Frame::pong(Bytes::from_static(b"unsolict")),
                                                                };
                                                                step = step.wrapping_add(1);
                                                                if ws.send(frame).await.is_err() {
                                                                    break;
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        });
                                        Ok::<_, std::io::Error>(resp.map(|_| EmptyBody))
                                    }
                                }),
                            )
                            .with_upgrades()
                            .await;
                    });
                }
            }
        }
    });

    ProbeTestServer {
        addr,
        ws_conns,
        head_count,
        client_text_count,
        head_fail,
        shutdown,
    }
}

#[tokio::test]
async fn ws_pool_high_rate_stream_with_inactive_keepalive_measures_rfc6455_rtt() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let srv = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_millis(5),
        },
        Duration::ZERO,
    )
    .await;

    let (transport, _) = plaintext_transport(11);
    let pool = WsConnectionPool::new(rt, Arc::clone(&transport), ReconnectPolicy::default())
        .with_rtt_config(WsRttConfig {
            initial_delay: Duration::ZERO,
            probe_interval: Duration::from_millis(40),
            jitter_pct: 0,
            pong_timeout: Duration::from_millis(200),
            ..WsRttConfig::market_default()
        });
    let mut metrics_rx = pool.subscribe_metrics();
    let cancel = CancellationToken::new();

    let session = pool
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{}/ws", srv.addr)),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            Some(KeepaliveSpec {
                interval: Duration::from_secs(60),
                send_while_active: false,
                payload: WsMessage::Text(SmolStr::new_static("ping")),
            }),
            &cancel,
        )
        .await
        .unwrap();

    let mut sub = session.subscribe(32, None, None).unwrap();
    let mut ticks = 0u32;
    while ticks < 3 {
        if let Ok(Some(StreamEvent::Item(WsMessage::Text(t)))) =
            tokio::time::timeout(Duration::from_millis(200), sub.stream_mut().recv()).await
            && t.as_str() == "tick"
        {
            ticks += 1;
        }
    }

    wait_watch(&mut metrics_rx, Duration::from_millis(500), |snap| {
        snap.iter().any(|m| {
            m.id == "binance:spot"
                && m.kind == WsMetricKind::ActiveStream
                && m.state == WsConnectionState::Connected
                && m.rtt_ms.is_some_and(|ms| ms < 500)
        })
    })
    .await;
    assert_eq!(srv.client_text_count.load(Ordering::SeqCst), 0);

    pool.close_all();
    wait_watch(&mut metrics_rx, Duration::from_secs(2), |snap| {
        snap.is_empty()
    })
    .await;
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn ws_pool_json_or_text_pong_never_fakes_rtt() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let srv = spawn_probe_test_server(TestWsMode::PushFakePongsOnly, Duration::ZERO).await;

    let (transport, _) = plaintext_transport(11);
    let pool = WsConnectionPool::new(rt, Arc::clone(&transport), ReconnectPolicy::default())
        .with_rtt_config(WsRttConfig {
            initial_delay: Duration::from_secs(60),
            ..WsRttConfig::market_default()
        });
    let mut metrics_rx = pool.subscribe_metrics();
    let cancel = CancellationToken::new();

    let session = pool
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Hyperliquid,
                scope: SmolStr::new_static("core-perp"),
                url: SmolStr::new(format!("ws://{}/ws", srv.addr)),
            },
            RouteKey::new_static("venue:hyperliquid"),
            HeaderMap::new(),
            Some(KeepaliveSpec {
                interval: Duration::from_millis(10),
                send_while_active: true,
                payload: WsMessage::Text(SmolStr::new_static("{\"method\":\"ping\"}")),
            }),
            &cancel,
        )
        .await
        .unwrap();

    let mut sub = session.subscribe(32, None, None).unwrap();
    let mut saw_json_pong = false;
    let mut saw_text_pong = false;
    let mut saw_unsolicited_pong = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline
        && !(saw_json_pong && saw_text_pong && saw_unsolicited_pong)
    {
        if let Ok(Some(StreamEvent::Item(msg))) =
            tokio::time::timeout(Duration::from_millis(200), sub.stream_mut().recv()).await
        {
            match msg {
                WsMessage::Text(t) if t.as_str() == "{\"channel\":\"pong\"}" => {
                    saw_json_pong = true;
                }
                WsMessage::Text(t) if t.as_str() == "pong" => saw_text_pong = true,
                WsMessage::Pong(_) => saw_unsolicited_pong = true,
                _ => {}
            }
        }
    }
    assert!(saw_json_pong);
    assert!(saw_text_pong);
    assert!(saw_unsolicited_pong);

    let snap = metrics_rx.borrow_and_update().clone();
    let metric = snap
        .iter()
        .find(|m| m.id == "hyperliquid:core-perp")
        .expect("active stream metric");
    assert_eq!(metric.kind, WsMetricKind::ActiveStream);
    assert_eq!(metric.state, WsConnectionState::Connected);
    assert_eq!(metric.rtt_ms, None);

    pool.close_all();
    wait_watch(&mut metrics_rx, Duration::from_secs(2), |snap| {
        snap.is_empty()
    })
    .await;
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn ws_pool_dropped_ping_while_streaming_falls_back_to_endpoint_prober() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let srv = spawn_probe_test_server(
        TestWsMode::DropPingWhileStreaming {
            tick_interval: Duration::from_millis(8),
        },
        Duration::ZERO,
    )
    .await;
    srv.head_fail.store(true, Ordering::Release);

    let (transport, _) = plaintext_transport(11);
    let pool = WsConnectionPool::new(rt, Arc::clone(&transport), ReconnectPolicy::default())
        .with_rtt_config(WsRttConfig {
            initial_delay: Duration::ZERO,
            probe_interval: Duration::from_millis(30),
            jitter_pct: 0,
            pong_timeout: Duration::from_millis(45),
            unsupported_threshold: 2,
            stale_after: Duration::from_secs(10),
            fallback_interval: Duration::from_millis(45),
            strict_rfc6455_liveness: false,
        });
    let mut metrics_rx = pool.subscribe_metrics();
    let cancel = CancellationToken::new();

    let session = pool
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Okx,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{}/ws", srv.addr)),
            },
            RouteKey::new_static("venue:okx"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut sub = session.subscribe(256, None, None).unwrap();

    wait_cond(Duration::from_secs(3), || {
        srv.head_count.load(Ordering::SeqCst) >= 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        metrics_rx
            .borrow_and_update()
            .iter()
            .find(|m| m.id == "okx:spot")
            .and_then(|m| m.rtt_ms),
        None
    );

    srv.head_fail.store(false, Ordering::Release);
    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| {
            m.id == "okx:spot"
                && m.kind == WsMetricKind::ActiveStream
                && m.state == WsConnectionState::Connected
                && m.rtt_ms.is_some()
        })
    })
    .await;
    assert_eq!(srv.ws_conns.load(Ordering::SeqCst), 1);
    assert!(srv.head_count.load(Ordering::SeqCst) >= 2);

    let mut ticks = 0u32;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while ticks < 5 && tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(100), sub.stream_mut().recv()).await
        {
            assert_ne!(ev, StreamEvent::GapDetected);
            if matches!(ev, StreamEvent::Item(WsMessage::Text(ref t)) if t.as_str() == "tick") {
                ticks += 1;
            }
        }
    }
    assert_eq!(ticks, 5);

    pool.close_all();
    wait_watch(&mut metrics_rx, Duration::from_secs(2), |snap| {
        snap.is_empty()
    })
    .await;
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn ws_pool_half_open_silent_disconnect_after_first_pong_triggers_reconnect() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let srv = spawn_probe_test_server(TestWsMode::PongOnceThenSilent, Duration::ZERO).await;

    let (transport, _) = plaintext_transport(11);
    let pool = WsConnectionPool::new(
        rt,
        Arc::clone(&transport),
        ReconnectPolicy {
            initial_delay: Duration::from_millis(15),
            max_delay: Duration::from_millis(30),
            max_attempts: Some(3),
        },
    )
    .with_rtt_config(WsRttConfig {
        initial_delay: Duration::ZERO,
        probe_interval: Duration::from_millis(35),
        jitter_pct: 0,
        pong_timeout: Duration::from_millis(70),
        unsupported_threshold: 2,
        stale_after: Duration::from_secs(10),
        fallback_interval: Duration::from_millis(50),
        strict_rfc6455_liveness: false,
    });
    let mut metrics_rx = pool.subscribe_metrics();
    let cancel = CancellationToken::new();

    let session = pool
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Polymarket,
                scope: SmolStr::new_static("predict"),
                url: SmolStr::new(format!("ws://{}/ws", srv.addr)),
            },
            RouteKey::new_static("venue:polymarket"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut sub = session.subscribe(16, None, None).unwrap();

    wait_watch(&mut metrics_rx, Duration::from_secs(2), |snap| {
        snap.iter().any(|m| {
            m.id == "polymarket:predict"
                && m.state == WsConnectionState::Connected
                && m.rtt_ms.is_some()
        })
    })
    .await;

    let mut saw_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(200), sub.stream_mut().recv()).await
        {
            saw_gap = true;
            break;
        }
    }
    assert!(saw_gap);

    wait_watch(&mut metrics_rx, Duration::from_secs(2), |snap| {
        snap.iter().any(|m| {
            m.id == "polymarket:predict"
                && m.state == WsConnectionState::Connected
                && m.rtt_ms.is_some()
        })
    })
    .await;
    assert!(srv.ws_conns.load(Ordering::SeqCst) >= 2);

    pool.close_all();
    wait_watch(&mut metrics_rx, Duration::from_secs(2), |snap| {
        snap.is_empty()
    })
    .await;
    transport.lifecycle().cancel();
}

struct DefaultProbeStub;

impl VenueAdapter for DefaultProbeStub {
    fn venue_id(&self) -> VenueId {
        VenueId::Polymarket
    }

    fn load_catalog<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        Box::pin(async { Ok(LoadedCatalog::default()) })
    }

    fn disconnect(&self) {}

    fn supported_timeframes(&self, _route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        Ok(Vec::new())
    }

    fn supported_adjustments(&self, _route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        Ok(Vec::new())
    }

    fn order_book_depth(&self, _route: &VenueRoute) -> Result<u16, MarketError> {
        Ok(0)
    }

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter> {
        None
    }

    fn perp_stats(&self) -> Option<&dyn PerpStatsAdapter> {
        None
    }

    fn prediction_feed(&self) -> Option<&dyn PredictionAdapter> {
        None
    }

    fn hyperliquid_wallet(&self) -> Option<&dyn HyperliquidWalletAdapter> {
        None
    }
}

#[tokio::test]
async fn market_hub_idle_probe_full_lifecycle() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let srv = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::ZERO,
    )
    .await;
    let slow_srv = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::from_secs(5),
    )
    .await;

    let (transport, _sys) = plaintext_transport(1);
    let (proxy_addr, proxy_connects, proxy_cancel) = spawn_http_connect_proxy().await;
    let (venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());

    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    *binance.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:binance"),
        url: Url::parse(&format!("ws://{}/ws", srv.addr)).unwrap(),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BN"),
    });
    let okx = Arc::new(FullStubAdapter::new(VenueId::Okx, true));

    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance.clone(), okx],
        ReconnectPolicy::default(),
    );
    assert_eq!(DefaultProbeStub.probe_target(hub.context()), None);
    assert!(!DefaultProbeStub.on_proxy_changed(hub.context()));
    DefaultProbeStub.on_venue_config_changed(hub.context(), StreamCloseReason::Cancelled);
    let mut metrics_rx = hub.subscribe_ws_metrics();

    hub.load(VenueId::Binance).await.unwrap();
    hub.load(VenueId::Okx).await.unwrap();

    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| {
            m.id == "binance:probe"
                && m.kind == WsMetricKind::IdleProbe
                && m.state == WsConnectionState::Connected
                && m.rtt_ms.is_some()
        })
    })
    .await;
    assert_eq!(srv.head_count.load(Ordering::SeqCst), 1);
    assert!(!metrics_rx.borrow().iter().any(|m| m.id == "okx:probe"));

    let existing_probe = metrics_rx
        .borrow()
        .iter()
        .find(|m| m.id == "binance:probe")
        .unwrap()
        .clone();
    hub.ws_pool().upsert_idle_probe_metric(
        VenueId::Binance,
        WsConnectionMetrics {
            updated_at: UnixMillis::ZERO,
            ..existing_probe
        },
    );
    assert!(!metrics_rx.has_changed().unwrap());

    hub.probe_idle_venues();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(srv.head_count.load(Ordering::SeqCst), 1);

    assert!(!hub.ws_pool().has_active_venue_ws(VenueId::Binance));
    let ws_cancel = CancellationToken::new();
    let s1 = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{}/ws", srv.addr)),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &ws_cancel,
        )
        .await
        .unwrap();
    assert!(hub.ws_pool().has_active_venue_ws(VenueId::Binance));

    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter()
            .any(|m| m.id == "binance:spot" && m.kind == WsMetricKind::ActiveStream)
            && !snap.iter().any(|m| m.id == "binance:probe")
    })
    .await;

    hub.probe_idle_venues();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(srv.head_count.load(Ordering::SeqCst), 1);

    hub.ws_pool().upsert_external_metric(WsConnectionMetrics {
        id: SmolStr::new_static("longbridge:us"),
        label: SmolStr::new_static("Longbridge"),
        short_label: SmolStr::new_static("LB"),
        scope: SmolStr::new_static("us"),
        kind: WsMetricKind::ActiveStream,
        state: WsConnectionState::Connected,
        rtt_ms: Some(8),
        updated_at: UnixMillis::now(),
    });
    assert!(hub.ws_pool().has_active_venue_ws(VenueId::Longbridge));
    hub.ws_pool().remove_external_metric("longbridge:us");
    assert!(!hub.ws_pool().has_active_venue_ws(VenueId::Longbridge));

    s1.close();
    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        !snap.iter().any(|m| m.id == "binance:spot")
            && snap
                .iter()
                .any(|m| m.id == "binance:probe" && m.kind == WsMetricKind::IdleProbe)
    })
    .await;

    hub.probe_idle_venues();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(srv.head_count.load(Ordering::SeqCst), 1);

    let _ = transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(
                RouteKey::new_static("venue:binance"),
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: proxy_addr.port(),
                    auth: None,
                }),
            ),
    );
    wait_cond(Duration::from_secs(3), || {
        srv.head_count.load(Ordering::SeqCst) == 2 && proxy_connects.load(Ordering::Acquire) >= 1
    })
    .await;
    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| m.id == "binance:probe")
    })
    .await;

    venues_tx
        .send(Arc::new(VenuesSnapshot {
            settings: VenueSettings {
                binance_spot_ws: BinanceSpotWsOrigin::Port443,
                ..VenueSettings::default()
            },
            generation: 2,
            longbridge_credentials_generation: 1,
        }))
        .unwrap();
    wait_cond(Duration::from_secs(3), || {
        srv.head_count.load(Ordering::SeqCst) == 3
    })
    .await;
    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| m.id == "binance:probe")
    })
    .await;

    let s2 = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{}/ws", srv.addr)),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &ws_cancel,
        )
        .await
        .unwrap();
    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| m.id == "binance:spot") && !snap.iter().any(|m| m.id == "binance:probe")
    })
    .await;

    let _ = transport
        .router()
        .update_table(ProxyTable::default().with_default(ProxyRule::System));
    wait_cond(Duration::from_secs(3), || {
        s2.is_closed() && srv.head_count.load(Ordering::SeqCst) == 4
    })
    .await;
    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| m.id == "binance:probe") && !snap.iter().any(|m| m.id == "binance:spot")
    })
    .await;

    *binance.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:binance"),
        url: Url::parse(&format!("ws://{}/ws", slow_srv.addr)).unwrap(),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BN"),
    });
    venues_tx
        .send(Arc::new(VenuesSnapshot {
            settings: VenueSettings {
                binance_spot_ws: BinanceSpotWsOrigin::Port9443,
                ..VenueSettings::default()
            },
            generation: 3,
            longbridge_credentials_generation: 1,
        }))
        .unwrap();
    wait_cond(Duration::from_secs(3), || {
        slow_srv.head_count.load(Ordering::SeqCst) >= 1
    })
    .await;

    let t0 = std::time::Instant::now();
    hub.disconnect(VenueId::Binance).await;
    let disconnect_elapsed = t0.elapsed();
    assert!(disconnect_elapsed < Duration::from_millis(50));
    assert!(!hub.is_loaded(VenueId::Binance));
    assert!(
        !metrics_rx
            .borrow_and_update()
            .iter()
            .any(|m| m.id.starts_with("binance:"))
    );

    hub.probe_idle_venues();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        !metrics_rx
            .borrow_and_update()
            .iter()
            .any(|m| m.id.starts_with("binance:"))
    );

    proxy_cancel.cancel();
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn ws_pool_failed_or_cancelled_get_or_connect_does_not_suppress_idle_probe_or_overcount_sessions()
 {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let srv = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::ZERO,
    )
    .await;

    let (transport, _) = plaintext_transport(1);
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());

    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    *binance.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:binance"),
        url: Url::parse(&format!("ws://{}/ws", srv.addr)).unwrap(),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BN"),
    });

    let hub = MarketHub::new(
        rt.clone(),
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance],
        ReconnectPolicy::default(),
    );
    let mut metrics_rx = hub.subscribe_ws_metrics();

    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);

    let failed_res = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{closed_addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &CancellationToken::new(),
        )
        .await;
    assert!(failed_res.is_err());
    assert!(!hub.ws_pool().has_active_venue_ws(VenueId::Binance));
    assert_eq!(hub.ws_pool().active_sessions(), 0);

    let silent_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let silent_addr = silent_listener.local_addr().unwrap();
    let accept_task = rt.spawn(async move {
        let _conn = silent_listener.accept().await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    });
    let cancel_dial = CancellationToken::new();
    let cancel_trigger = cancel_dial.clone();
    rt.spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel_trigger.cancel();
    });
    let cancelled_res = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("usd-m-perp"),
                url: SmolStr::new(format!("ws://{silent_addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &cancel_dial,
        )
        .await;
    assert_eq!(cancelled_res.err(), Some(MarketError::Cancelled));
    assert!(!hub.ws_pool().has_active_venue_ws(VenueId::Binance));
    assert_eq!(hub.ws_pool().active_sessions(), 0);
    accept_task.abort();

    hub.load(VenueId::Binance).await.unwrap();
    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| {
            m.id == "binance:probe"
                && m.kind == WsMetricKind::IdleProbe
                && m.state == WsConnectionState::Connected
                && m.rtt_ms.is_some()
        })
    })
    .await;
    assert!(srv.head_count.load(Ordering::SeqCst) >= 1);

    transport.lifecycle().cancel();
}

async fn recv_close_reason(
    stream: &mut DataStream<WsMessage>,
    timeout: Duration,
) -> StreamCloseReason {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(StreamEvent::Status(StreamState::Closed(reason)))) =
            tokio::time::timeout(Duration::from_millis(200), stream.recv()).await
        {
            return reason;
        }
    }
    panic!("timed out waiting for StreamState::Closed");
}

#[tokio::test]
async fn market_hub_proxy_isolation_okx_live_binance_switches_system_to_direct() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let srv_bn = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::ZERO,
    )
    .await;
    let srv_okx = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::ZERO,
    )
    .await;
    let srv_hl = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::ZERO,
    )
    .await;
    let srv_pm = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::ZERO,
    )
    .await;
    let ws_srv_addr = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    let (sys_proxy_addr, sys_proxy_connects, sys_proxy_cancel) = spawn_http_connect_proxy().await;

    let sys = Arc::new(StubSysProxy::new(1));
    sys.set(
        1,
        ResolvedProxy::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: sys_proxy_addr.port(),
            auth: None,
        }),
    );
    let initial_table = ProxyTable::default()
        .with_default(ProxyRule::System)
        .with_override(RouteKey::new_static("venue:polymarket"), ProxyRule::Direct);
    let transport = Arc::new(TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        initial_table,
        sys.clone(),
    ));
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());

    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    *binance.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:binance"),
        url: Url::parse(&format!("ws://{}/ws", srv_bn.addr)).unwrap(),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BN"),
    });
    let okx = Arc::new(FullStubAdapter::new(VenueId::Okx, true));
    *okx.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:okx"),
        url: Url::parse(&format!("ws://{}/ws", srv_okx.addr)).unwrap(),
        label: SmolStr::new_static("OKX"),
        short_label: SmolStr::new_static("OKX"),
    });
    let hyperliquid = Arc::new(FullStubAdapter::new(VenueId::Hyperliquid, true));
    *hyperliquid.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:hyperliquid"),
        url: Url::parse(&format!("ws://{}/ws", srv_hl.addr)).unwrap(),
        label: SmolStr::new_static("Hyperliquid"),
        short_label: SmolStr::new_static("HL"),
    });
    let polymarket = Arc::new(FullStubAdapter::new(VenueId::Polymarket, true));
    *polymarket.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:polymarket"),
        url: Url::parse(&format!("ws://{}/ws", srv_pm.addr)).unwrap(),
        label: SmolStr::new_static("Polymarket"),
        short_label: SmolStr::new_static("PM"),
    });

    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![
            binance.clone(),
            okx.clone(),
            hyperliquid.clone(),
            polymarket.clone(),
        ],
        ReconnectPolicy::default(),
    );
    let mut metrics_rx = hub.subscribe_ws_metrics();

    hub.load(VenueId::Okx).await.unwrap();
    hub.load(VenueId::Hyperliquid).await.unwrap();
    hub.load(VenueId::Polymarket).await.unwrap();
    hub.load(VenueId::Binance).await.unwrap();

    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| m.id == "hyperliquid:probe")
            && snap.iter().any(|m| m.id == "polymarket:probe")
    })
    .await;

    let cancel = CancellationToken::new();
    let okx_session = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Okx,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:okx"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let binance_session = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut okx_sub = okx_session.subscribe(8, None, None).unwrap();
    let mut bn_sub = binance_session.subscribe(8, None, None).unwrap();

    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| m.id == "okx:spot") && snap.iter().any(|m| m.id == "binance:spot")
    })
    .await;

    let resolve_calls_before = sys.resolve_calls();
    let hl_probes_before = srv_hl.head_count.load(Ordering::SeqCst);
    let pm_probes_before = srv_pm.head_count.load(Ordering::SeqCst);
    let okx_probes_before = srv_okx.head_count.load(Ordering::SeqCst);
    let bn_probes_before = srv_bn.head_count.load(Ordering::SeqCst);
    let proxy_conns_before = sys_proxy_connects.load(Ordering::Acquire);

    let outcome = transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(RouteKey::new_static("venue:binance"), ProxyRule::Direct)
            .with_override(RouteKey::new_static("venue:polymarket"), ProxyRule::Direct),
    );
    assert!(outcome.changed);

    wait_cond(Duration::from_secs(3), || {
        binance_session.is_closed() && srv_bn.head_count.load(Ordering::SeqCst) > bn_probes_before
    })
    .await;

    let bn_reason = recv_close_reason(bn_sub.stream_mut(), Duration::from_secs(2)).await;
    assert_eq!(bn_reason, StreamCloseReason::RouteChanged);

    assert!(!okx_session.is_closed());
    assert_eq!(hub.ws_pool().active_sessions(), 1);
    assert_eq!(srv_hl.head_count.load(Ordering::SeqCst), hl_probes_before);
    assert_eq!(srv_pm.head_count.load(Ordering::SeqCst), pm_probes_before);
    assert_eq!(srv_okx.head_count.load(Ordering::SeqCst), okx_probes_before);
    assert_eq!(sys.resolve_calls(), resolve_calls_before);
    assert_eq!(
        sys_proxy_connects.load(Ordering::Acquire),
        proxy_conns_before
    );

    okx_session
        .send(WsMessage::Text(SmolStr::new_static("okx:still-live")))
        .await
        .unwrap();
    let mut got_okx_echo = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(StreamEvent::Item(WsMessage::Text(t)))) =
            tokio::time::timeout(Duration::from_millis(200), okx_sub.stream_mut().recv()).await
            && t.as_str() == "okx:still-live"
        {
            got_okx_echo = true;
            break;
        }
    }
    assert!(got_okx_echo);

    sys_proxy_cancel.cancel();
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn market_hub_default_proxy_change_preserves_override_and_os_flip_isolates_direct_named() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let ws_srv_addr = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    let (proxy_sys_addr, _, proxy_sys_cancel) = spawn_http_connect_proxy().await;
    let (proxy_named_addr, _, proxy_named_cancel) = spawn_http_connect_proxy().await;
    let (proxy_other_addr, _, proxy_other_cancel) = spawn_http_connect_proxy().await;

    let sys = Arc::new(StubSysProxy::new(1));
    sys.set(
        1,
        ResolvedProxy::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: proxy_sys_addr.port(),
            auth: None,
        }),
    );

    let named_rule = ProxyRule::Http(ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: proxy_named_addr.port(),
        auth: None,
    });
    let initial_table = ProxyTable::default()
        .with_default(ProxyRule::System)
        .with_override(RouteKey::new_static("venue:okx"), named_rule.clone())
        .with_override(RouteKey::new_static("venue:polymarket"), ProxyRule::Direct);

    let transport = Arc::new(TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        initial_table,
        sys.clone(),
    ));
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());

    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![
            Arc::new(FullStubAdapter::new(VenueId::Binance, true)),
            Arc::new(FullStubAdapter::new(VenueId::Okx, true)),
            Arc::new(FullStubAdapter::new(VenueId::Polymarket, true)),
        ],
        ReconnectPolicy::default(),
    );

    let cancel = CancellationToken::new();
    let okx_s = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Okx,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:okx"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let pm_s = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Polymarket,
                scope: SmolStr::new_static("predict"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:polymarket"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let bn_s1 = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut bn_sub1 = bn_s1.subscribe(8, None, None).unwrap();

    let _ = transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::Direct)
            .with_override(RouteKey::new_static("venue:okx"), named_rule.clone())
            .with_override(RouteKey::new_static("venue:polymarket"), ProxyRule::Direct),
    );
    wait_cond(Duration::from_secs(3), || bn_s1.is_closed()).await;
    assert_eq!(
        recv_close_reason(bn_sub1.stream_mut(), Duration::from_secs(2)).await,
        StreamCloseReason::RouteChanged
    );
    assert!(!okx_s.is_closed());
    assert!(!pm_s.is_closed());

    let _ = transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(RouteKey::new_static("venue:okx"), named_rule.clone())
            .with_override(RouteKey::new_static("venue:polymarket"), ProxyRule::Direct),
    );
    let bn_s2 = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut bn_sub2 = bn_s2.subscribe(8, None, None).unwrap();

    let resolves_before_os_flip = sys.resolve_calls();
    sys.set(
        2,
        ResolvedProxy::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: proxy_other_addr.port(),
            auth: None,
        }),
    );
    assert!(transport.router().refresh_system_proxy());
    wait_cond(Duration::from_secs(3), || bn_s2.is_closed()).await;
    assert_eq!(
        recv_close_reason(bn_sub2.stream_mut(), Duration::from_secs(2)).await,
        StreamCloseReason::RouteChanged
    );
    assert!(!okx_s.is_closed());
    assert!(!pm_s.is_closed());
    assert_eq!(sys.resolve_calls(), resolves_before_os_flip + 1);

    let bn_s3 = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut bn_sub3 = bn_s3.subscribe(8, None, None).unwrap();
    let _ = transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::Direct)
            .with_override(RouteKey::new_static("venue:okx"), named_rule)
            .with_override(RouteKey::new_static("venue:polymarket"), ProxyRule::Direct),
    );
    wait_cond(Duration::from_secs(3), || bn_s3.is_closed()).await;
    assert_eq!(
        recv_close_reason(bn_sub3.stream_mut(), Duration::from_secs(2)).await,
        StreamCloseReason::RouteChanged
    );
    assert!(!okx_s.is_closed());
    assert!(!pm_s.is_closed());

    proxy_sys_cancel.cancel();
    proxy_named_cancel.cancel();
    proxy_other_cancel.cancel();
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn ws_pool_stalled_inflight_dial_aborted_on_own_route_change_while_unrelated_stay_alive() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let okx_srv = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(false)),
    )
    .await;

    let stalled_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stalled_addr = stalled_listener.local_addr().unwrap();
    let stalled_accepted = Arc::new(tokio::sync::Notify::new());
    let stalled_accepted_srv = Arc::clone(&stalled_accepted);
    let stalled_task = rt.spawn(async move {
        let Ok((_stream, _)) = stalled_listener.accept().await else {
            return;
        };
        stalled_accepted_srv.notify_one();
        tokio::time::sleep(Duration::from_secs(30)).await;
    });

    let delayed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let delayed_addr = delayed_listener.local_addr().unwrap();
    let hl_started = Arc::new(tokio::sync::Notify::new());
    let hl_release = Arc::new(tokio::sync::Notify::new());
    let hl_started_srv = Arc::clone(&hl_started);
    let hl_release_srv = Arc::clone(&hl_release);
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = delayed_listener.accept().await else {
                break;
            };
            let started = Arc::clone(&hl_started_srv);
            let release = Arc::clone(&hl_release_srv);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let started = Arc::clone(&started);
                            let release = Arc::clone(&release);
                            async move {
                                started.notify_one();
                                release.notified().await;
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                tokio::spawn(async move {
                                    let _ws = fut.await;
                                });
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });

    let sys = Arc::new(StubSysProxy::new(1));
    sys.set(1, ResolvedProxy::Direct);
    let transport = Arc::new(TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(RouteKey::new_static("venue:hyperliquid"), ProxyRule::Direct),
        sys,
    ));
    let pool = Arc::new(WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy::default(),
    ));
    let cancel = CancellationToken::new();

    let okx_live = pool
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Okx,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{okx_srv}/ws")),
            },
            RouteKey::new_static("venue:okx"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut okx_sub = okx_live.subscribe(8, None, None).unwrap();

    let bn_dial_task = rt.spawn({
        let pool = Arc::clone(&pool);
        let cancel = cancel.clone();
        async move {
            pool.get_or_connect(
                WsConnKey {
                    venue: VenueId::Binance,
                    scope: SmolStr::new_static("spot"),
                    url: SmolStr::new(format!("ws://{stalled_addr}/ws")),
                },
                RouteKey::new_static("venue:binance"),
                HeaderMap::new(),
                None,
                &cancel,
            )
            .await
        }
    });
    stalled_accepted.notified().await;

    let hl_dial_task = rt.spawn({
        let pool = Arc::clone(&pool);
        let cancel = cancel.clone();
        async move {
            pool.get_or_connect(
                WsConnKey {
                    venue: VenueId::Hyperliquid,
                    scope: SmolStr::new_static("core-perp"),
                    url: SmolStr::new(format!("ws://{delayed_addr}/ws")),
                },
                RouteKey::new_static("venue:hyperliquid"),
                HeaderMap::new(),
                None,
                &cancel,
            )
            .await
        }
    });
    hl_started.notified().await;

    assert!(pool.has_active_venue_ws(VenueId::Binance));
    assert!(pool.has_active_venue_ws(VenueId::Hyperliquid));
    assert_eq!(pool.active_sessions(), 3);

    let _ = transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(
                RouteKey::new_static("venue:binance"),
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 18081,
                    auth: None,
                }),
            )
            .with_override(RouteKey::new_static("venue:hyperliquid"), ProxyRule::Direct),
    );
    let mask = pool.invalidate_stale_routes(transport.router());
    assert_eq!(
        mask,
        market_model::venue::VenueMask::single(VenueId::Binance)
    );

    let bn_res = tokio::time::timeout(Duration::from_millis(500), bn_dial_task)
        .await
        .expect("stalled dial aborted immediately")
        .unwrap();
    assert_eq!(bn_res.err(), Some(MarketError::Cancelled));
    assert!(!pool.has_active_venue_ws(VenueId::Binance));
    assert!(!okx_live.is_closed());

    hl_release.notify_waiters();
    let hl_live = hl_dial_task.await.unwrap().unwrap();
    assert!(!hl_live.is_closed());

    okx_live
        .send(WsMessage::Text(SmolStr::new_static("okx:alive")))
        .await
        .unwrap();
    let mut got_echo = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(StreamEvent::Item(WsMessage::Text(t)))) =
            tokio::time::timeout(Duration::from_millis(200), okx_sub.stream_mut().recv()).await
            && t.as_str() == "okx:alive"
        {
            got_echo = true;
            break;
        }
    }
    assert!(got_echo);

    let post_dial_task = rt.spawn({
        let pool = Arc::clone(&pool);
        let cancel = cancel.clone();
        async move {
            pool.get_or_connect(
                WsConnKey {
                    venue: VenueId::Binance,
                    scope: SmolStr::new_static("usd-m-perp"),
                    url: SmolStr::new(format!("ws://{delayed_addr}/ws")),
                },
                RouteKey::new_static("venue:binance-post"),
                HeaderMap::new(),
                None,
                &cancel,
            )
            .await
        }
    });
    hl_started.notified().await;
    let _ = transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(
                RouteKey::new_static("venue:binance-post"),
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 18082,
                    auth: None,
                }),
            ),
    );
    hl_release.notify_waiters();
    let post_res = post_dial_task.await.unwrap();
    assert_eq!(post_res.err(), Some(MarketError::Cancelled));

    stalled_task.abort();
    pool.close_all();
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn ws_pool_metadata_updated_preserves_session_dial_and_updates_active_route_on_reconnect() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let drop_first = Arc::new(AtomicBool::new(true));
    let ws_srv_addr = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::clone(&drop_first),
    )
    .await;

    let delayed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let delayed_addr = delayed_listener.local_addr().unwrap();
    let dial_started = Arc::new(tokio::sync::Notify::new());
    let dial_release = Arc::new(tokio::sync::Notify::new());
    let dial_started_srv = Arc::clone(&dial_started);
    let dial_release_srv = Arc::clone(&dial_release);
    rt.spawn(async move {
        let Ok((stream, _)) = delayed_listener.accept().await else {
            return;
        };
        let io = TokioIo::new(stream);
        let _ = http1::Builder::new()
            .serve_connection(
                io,
                service_fn(move |mut req: Request<Incoming>| {
                    let started = Arc::clone(&dial_started_srv);
                    let release = Arc::clone(&dial_release_srv);
                    async move {
                        started.notify_one();
                        release.notified().await;
                        let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                        tokio::spawn(async move {
                            let _ws = fut.await;
                        });
                        Ok::<_, hyper::Error>(resp)
                    }
                }),
            )
            .with_upgrades()
            .await;
    });

    let (transport, _) = plaintext_transport(11);
    let pool = Arc::new(WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy {
            initial_delay: Duration::from_millis(20),
            max_delay: Duration::from_millis(40),
            max_attempts: Some(3),
        },
    ));
    let cancel = CancellationToken::new();

    let session = pool
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut sub = session.subscribe(8, None, None).unwrap();
    assert!(session.active_route().rule_is_system);

    let _ = transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(RouteKey::new_static("venue:binance"), ProxyRule::Direct),
    );
    assert_eq!(
        pool.invalidate_stale_routes(transport.router()),
        market_model::venue::VenueMask::EMPTY
    );
    assert!(!session.is_closed());
    assert!(!session.active_route().rule_is_system);
    assert_eq!(session.active_route().route_generation, 2);

    let _ = transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(RouteKey::new_static("venue:okx"), ProxyRule::Direct),
    );
    let _ = session
        .send(WsMessage::Text(SmolStr::new_static("drop-once")))
        .await;
    let mut saw_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(200), sub.stream_mut().recv()).await
        {
            saw_gap = true;
            break;
        }
    }
    assert!(saw_gap);
    wait_cond(Duration::from_secs(3), || {
        session.active_route().rule_is_system && session.active_route().route_generation == 3
    })
    .await;

    let dial_task = rt.spawn({
        let pool = Arc::clone(&pool);
        let cancel = cancel.clone();
        async move {
            pool.get_or_connect(
                WsConnKey {
                    venue: VenueId::Hyperliquid,
                    scope: SmolStr::new_static("core-perp"),
                    url: SmolStr::new(format!("ws://{delayed_addr}/ws")),
                },
                RouteKey::new_static("venue:hyperliquid"),
                HeaderMap::new(),
                None,
                &cancel,
            )
            .await
        }
    });
    dial_started.notified().await;
    let _ = transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(RouteKey::new_static("venue:hyperliquid"), ProxyRule::Direct),
    );
    assert_eq!(
        pool.invalidate_stale_routes(transport.router()),
        market_model::venue::VenueMask::EMPTY
    );
    dial_release.notify_waiters();
    let hl_session = dial_task.await.unwrap().unwrap();
    assert!(!hl_session.active_route().rule_is_system);

    pool.close_all();
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn market_hub_venues_config_field_diff_isolation_all_5_cases() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let srv_bn = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::ZERO,
    )
    .await;
    let srv_okx = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::ZERO,
    )
    .await;
    let srv_lb = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::ZERO,
    )
    .await;
    let ws_srv_addr = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(false)),
    )
    .await;

    let (transport, _) = plaintext_transport(1);
    let initial_venues = VenuesSnapshot {
        settings: VenueSettings {
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 1,
        longbridge_credentials_generation: 1,
    };
    let (venues_tx, venues_rx) = watch::channel(Arc::new(initial_venues.clone()));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());

    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    *binance.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:binance"),
        url: Url::parse(&format!("ws://{}/ws", srv_bn.addr)).unwrap(),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BN"),
    });
    let okx = Arc::new(FullStubAdapter::new(VenueId::Okx, true));
    *okx.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:okx"),
        url: Url::parse(&format!("ws://{}/ws", srv_okx.addr)).unwrap(),
        label: SmolStr::new_static("OKX"),
        short_label: SmolStr::new_static("OKX"),
    });
    let longbridge = Arc::new(FullStubAdapter::new(VenueId::Longbridge, true));
    *longbridge.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:longbridge"),
        url: Url::parse(&format!("ws://{}/ws", srv_lb.addr)).unwrap(),
        label: SmolStr::new_static("Longbridge"),
        short_label: SmolStr::new_static("LB"),
    });

    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance.clone(), okx.clone(), longbridge.clone()],
        ReconnectPolicy::default(),
    );
    let mut metrics_rx = hub.subscribe_ws_metrics();

    hub.load(VenueId::Binance).await.unwrap();
    hub.load(VenueId::Okx).await.unwrap();
    hub.load(VenueId::Longbridge).await.unwrap();
    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| m.id == "binance:probe")
            && snap.iter().any(|m| m.id == "okx:probe")
            && snap.iter().any(|m| m.id == "longbridge:probe")
    })
    .await;

    let cancel = CancellationToken::new();
    let bn_spot = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let bn_perp = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Binance,
                scope: SmolStr::new_static("usd-m-perp"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:binance"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let okx_s = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Okx,
                scope: SmolStr::new_static("spot"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:okx"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let lb_s = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Longbridge,
                scope: SmolStr::new_static("us"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:longbridge"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();

    let mut bn_spot_sub = bn_spot.subscribe(8, None, None).unwrap();
    let mut okx_sub = okx_s.subscribe(8, None, None).unwrap();
    let mut lb_sub = lb_s.subscribe(8, None, None).unwrap();

    let bn_probes0 = srv_bn.head_count.load(Ordering::SeqCst);
    let okx_probes0 = srv_okx.head_count.load(Ordering::SeqCst);
    let lb_probes0 = srv_lb.head_count.load(Ordering::SeqCst);

    let mut snap = initial_venues;
    snap.settings.binance_spot_http = BinanceSpotHttpOrigin::Api1;
    snap.generation += 1;
    venues_tx.send(Arc::new(snap.clone())).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!bn_spot.is_closed());
    assert!(!bn_perp.is_closed());
    assert!(!okx_s.is_closed());
    assert!(!lb_s.is_closed());
    assert_eq!(srv_bn.head_count.load(Ordering::SeqCst), bn_probes0);
    assert_eq!(srv_okx.head_count.load(Ordering::SeqCst), okx_probes0);
    assert_eq!(srv_lb.head_count.load(Ordering::SeqCst), lb_probes0);

    snap.settings.binance_spot_ws = BinanceSpotWsOrigin::Port443;
    snap.generation += 1;
    venues_tx.send(Arc::new(snap.clone())).unwrap();
    wait_cond(Duration::from_secs(3), || bn_spot.is_closed()).await;
    assert_eq!(
        recv_close_reason(bn_spot_sub.stream_mut(), Duration::from_secs(2)).await,
        StreamCloseReason::RouteChanged
    );
    assert!(!bn_perp.is_closed());
    assert!(!okx_s.is_closed());
    assert!(!lb_s.is_closed());

    bn_perp.close();
    wait_cond(Duration::from_secs(3), || {
        !hub.ws_pool().has_active_venue_ws(VenueId::Binance)
    })
    .await;
    snap.settings.binance_spot_ws = BinanceSpotWsOrigin::Port9443;
    snap.generation += 1;
    venues_tx.send(Arc::new(snap.clone())).unwrap();
    wait_cond(Duration::from_secs(3), || {
        srv_bn.head_count.load(Ordering::SeqCst) > bn_probes0
    })
    .await;
    assert_eq!(srv_okx.head_count.load(Ordering::SeqCst), okx_probes0);
    assert_eq!(srv_lb.head_count.load(Ordering::SeqCst), lb_probes0);

    let bn_probes1 = srv_bn.head_count.load(Ordering::SeqCst);
    snap.settings.okx_region = OkxRegion::Europe;
    snap.generation += 1;
    venues_tx.send(Arc::new(snap.clone())).unwrap();
    wait_cond(Duration::from_secs(3), || {
        okx_s.is_closed() && srv_okx.head_count.load(Ordering::SeqCst) > okx_probes0
    })
    .await;
    assert_eq!(
        recv_close_reason(okx_sub.stream_mut(), Duration::from_secs(2)).await,
        StreamCloseReason::RouteChanged
    );
    assert!(!lb_s.is_closed());
    assert_eq!(srv_bn.head_count.load(Ordering::SeqCst), bn_probes1);
    assert_eq!(srv_lb.head_count.load(Ordering::SeqCst), lb_probes0);

    let okx_probes1 = srv_okx.head_count.load(Ordering::SeqCst);
    snap.settings.longbridge_region = LongbridgeRegion::China;
    snap.generation += 1;
    venues_tx.send(Arc::new(snap.clone())).unwrap();
    wait_cond(Duration::from_secs(3), || {
        lb_s.is_closed() && srv_lb.head_count.load(Ordering::SeqCst) > lb_probes0
    })
    .await;
    assert_eq!(
        recv_close_reason(lb_sub.stream_mut(), Duration::from_secs(2)).await,
        StreamCloseReason::RouteChanged
    );
    assert_eq!(
        *longbridge.venue_config_reasons.lock(),
        vec![StreamCloseReason::RouteChanged]
    );
    assert_eq!(srv_bn.head_count.load(Ordering::SeqCst), bn_probes1);
    assert_eq!(srv_okx.head_count.load(Ordering::SeqCst), okx_probes1);

    let lb_probes1 = srv_lb.head_count.load(Ordering::SeqCst);
    let lb_s2 = hub
        .ws_pool()
        .get_or_connect(
            WsConnKey {
                venue: VenueId::Longbridge,
                scope: SmolStr::new_static("us"),
                url: SmolStr::new(format!("ws://{ws_srv_addr}/ws")),
            },
            RouteKey::new_static("venue:longbridge"),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut lb_sub2 = lb_s2.subscribe(8, None, None).unwrap();

    snap.longbridge_credentials_generation += 1;
    snap.generation += 1;
    venues_tx.send(Arc::new(snap)).unwrap();
    wait_cond(Duration::from_secs(3), || lb_s2.is_closed()).await;
    assert_eq!(
        recv_close_reason(lb_sub2.stream_mut(), Duration::from_secs(2)).await,
        StreamCloseReason::Authentication
    );
    assert_eq!(
        *longbridge.venue_config_reasons.lock(),
        vec![
            StreamCloseReason::RouteChanged,
            StreamCloseReason::Authentication
        ]
    );
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(srv_lb.head_count.load(Ordering::SeqCst), lb_probes1);

    transport.lifecycle().cancel();
}

#[tokio::test]
async fn market_hub_on_proxy_changed_hook_and_idle_probe_target_url_diff() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let srv_a = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::ZERO,
    )
    .await;
    let srv_b = spawn_probe_test_server(
        TestWsMode::HighRateAutoPong {
            tick_interval: Duration::from_secs(60),
        },
        Duration::ZERO,
    )
    .await;

    let (transport, _) = plaintext_transport(1);
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn config::secret::SecretStore> = Arc::new(InMemorySecretStore::new());

    let longbridge = Arc::new(FullStubAdapter::new(VenueId::Longbridge, true));
    longbridge
        .proxy_changed_return
        .store(true, Ordering::Release);
    *longbridge.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:longbridge"),
        url: Url::parse(&format!("ws://{}/ws", srv_a.addr)).unwrap(),
        label: SmolStr::new_static("Longbridge"),
        short_label: SmolStr::new_static("LB"),
    });
    let binance = Arc::new(FullStubAdapter::new(VenueId::Binance, true));
    *binance.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:binance"),
        url: Url::parse(&format!("ws://{}/ws", srv_a.addr)).unwrap(),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BN"),
    });

    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![longbridge.clone(), binance.clone()],
        ReconnectPolicy::default(),
    );
    let mut metrics_rx = hub.subscribe_ws_metrics();

    hub.load(VenueId::Longbridge).await.unwrap();
    hub.load(VenueId::Binance).await.unwrap();
    wait_watch(&mut metrics_rx, Duration::from_secs(3), |snap| {
        snap.iter().any(|m| m.id == "longbridge:probe")
            && snap.iter().any(|m| m.id == "binance:probe")
    })
    .await;
    let lb_before = srv_a.head_count.load(Ordering::SeqCst);

    *binance.probe_target.lock() = Some(VenueProbeTarget {
        route_key: RouteKey::new_static("venue:binance"),
        url: Url::parse(&format!("ws://{}/ws", srv_b.addr)).unwrap(),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BN"),
    });

    let _ = transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(RouteKey::new_static("venue:okx"), ProxyRule::Direct),
    );

    wait_cond(Duration::from_secs(3), || {
        longbridge.proxy_changed_calls.load(Ordering::Acquire) >= 1
            && srv_a.head_count.load(Ordering::SeqCst) > lb_before
            && srv_b.head_count.load(Ordering::SeqCst) >= 1
    })
    .await;

    transport.lifecycle().cancel();
}

#[tokio::test]
async fn ws_pool_concurrent_waiter_vs_invalidate_stale_routes_no_orphaned_slot() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let first_started = Arc::new(tokio::sync::Notify::new());
    let first_release = Arc::new(tokio::sync::Notify::new());
    let conn_seq = Arc::new(AtomicU32::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    let first_started_srv = Arc::clone(&first_started);
    let first_release_srv = Arc::clone(&first_release);
    let conn_seq_srv = Arc::clone(&conn_seq);
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let idx = conn_seq_srv.fetch_add(1, Ordering::AcqRel);
            let started = Arc::clone(&first_started_srv);
            let release = Arc::clone(&first_release_srv);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let started = Arc::clone(&started);
                            let release = Arc::clone(&release);
                            async move {
                                if idx == 0 {
                                    started.notify_one();
                                    release.notified().await;
                                }
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                tokio::spawn(async move {
                                    let _ws = fut.await;
                                });
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });

    let (proxy_addr, _, proxy_cancel) = spawn_http_connect_proxy().await;
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let pool = Arc::new(WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy::default(),
    ));
    let key = WsConnKey {
        venue: VenueId::Binance,
        scope: SmolStr::new_static("spot"),
        url: SmolStr::new(format!("ws://{ws_addr}/ws")),
    };
    let route_key = RouteKey::new_static("venue:binance");
    let cancel = CancellationToken::new();

    let fut1 = pool.get_or_connect(
        key.clone(),
        route_key.clone(),
        HeaderMap::new(),
        None,
        &cancel,
    );
    tokio::pin!(fut1);
    let mut s1_early = None;
    tokio::select! {
        res = &mut fut1 => {
            s1_early = Some(res.unwrap());
        }
        _ = first_started.notified() => {}
    }
    assert!(s1_early.is_none());

    let t2 = rt.spawn({
        let pool = Arc::clone(&pool);
        let key = key.clone();
        let route_key = route_key.clone();
        let cancel = cancel.clone();
        async move {
            pool.get_or_connect(key, route_key, HeaderMap::new(), None, &cancel)
                .await
        }
    });
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }

    first_release.notify_one();
    let s1 = fut1.await.unwrap();
    assert!(!s1.is_closed());

    let _ = transport
        .router()
        .update_table(ProxyTable::default().with_override(
            route_key.clone(),
            ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: proxy_addr.port(),
                auth: None,
            }),
        ));
    let mask = pool.invalidate_stale_routes(transport.router());
    assert_eq!(
        mask,
        market_model::venue::VenueMask::single(VenueId::Binance)
    );
    assert!(s1.is_closed());

    let s2 = t2.await.unwrap().unwrap();
    assert!(!s2.is_closed());
    assert_eq!(pool.active_sessions(), 1);

    let _ = transport.router().update_table(ProxyTable::default());
    let mask2 = pool.invalidate_stale_routes(transport.router());
    assert_eq!(
        mask2,
        market_model::venue::VenueMask::single(VenueId::Binance)
    );
    assert!(s2.is_closed());

    proxy_cancel.cancel();
    pool.close_all();
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn ws_pool_concurrent_waiter_and_inflight_dial_vs_close_all_and_invalidate_venue() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let first_started = Arc::new(tokio::sync::Notify::new());
    let first_release = Arc::new(tokio::sync::Notify::new());
    let conn_seq = Arc::new(AtomicU32::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    let first_started_srv = Arc::clone(&first_started);
    let first_release_srv = Arc::clone(&first_release);
    let conn_seq_srv = Arc::clone(&conn_seq);
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let idx = conn_seq_srv.fetch_add(1, Ordering::AcqRel);
            let started = Arc::clone(&first_started_srv);
            let release = Arc::clone(&first_release_srv);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let started = Arc::clone(&started);
                            let release = Arc::clone(&release);
                            async move {
                                if idx == 0 {
                                    started.notify_one();
                                    release.notified().await;
                                }
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                tokio::spawn(async move {
                                    let _ws = fut.await;
                                });
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });

    let (transport, _) = plaintext_transport(1);
    let pool = Arc::new(WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy::default(),
    ));
    let key = WsConnKey {
        venue: VenueId::Binance,
        scope: SmolStr::new_static("spot"),
        url: SmolStr::new(format!("ws://{ws_addr}/ws")),
    };
    let route_key = RouteKey::new_static("venue:binance");
    let cancel = CancellationToken::new();

    let fut1 = pool.get_or_connect(
        key.clone(),
        route_key.clone(),
        HeaderMap::new(),
        None,
        &cancel,
    );
    tokio::pin!(fut1);
    let mut s1_early = None;
    tokio::select! {
        res = &mut fut1 => {
            s1_early = Some(res.unwrap());
        }
        _ = first_started.notified() => {}
    }
    assert!(s1_early.is_none());

    let t2 = rt.spawn({
        let pool = Arc::clone(&pool);
        let key = key.clone();
        let route_key = route_key.clone();
        let cancel = cancel.clone();
        async move {
            pool.get_or_connect(key, route_key, HeaderMap::new(), None, &cancel)
                .await
        }
    });
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }

    first_release.notify_one();
    let s1 = fut1.await.unwrap();
    assert!(!s1.is_closed());

    assert_eq!(
        pool.invalidate_venue_where(VenueId::Binance, StreamCloseReason::RouteChanged, |_| true),
        1
    );
    assert!(s1.is_closed());

    let s2 = t2.await.unwrap().unwrap();
    assert!(!s2.is_closed());
    assert_eq!(pool.active_sessions(), 1);

    let fut3 = pool.get_or_connect(
        key.clone(),
        route_key.clone(),
        HeaderMap::new(),
        None,
        &cancel,
    );
    assert!(Arc::ptr_eq(&fut3.await.unwrap(), &s2));

    let s2_close_all_res = {
        pool.close_all();
        s2.is_closed()
    };
    assert!(s2_close_all_res);
    assert_eq!(pool.active_sessions(), 0);

    conn_seq.store(0, Ordering::Release);
    let fut_inflight = pool.get_or_connect(
        key.clone(),
        route_key.clone(),
        HeaderMap::new(),
        None,
        &cancel,
    );
    tokio::pin!(fut_inflight);
    let mut early_inflight = None;
    tokio::select! {
        res = &mut fut_inflight => {
            early_inflight = Some(res);
        }
        _ = first_started.notified() => {}
    }
    assert!(early_inflight.is_none());
    let t_waiter = rt.spawn({
        let pool = Arc::clone(&pool);
        let key = key.clone();
        let route_key = route_key.clone();
        let cancel = cancel.clone();
        async move {
            pool.get_or_connect(key, route_key, HeaderMap::new(), None, &cancel)
                .await
        }
    });
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }

    pool.close_all();
    first_release.notify_one();
    assert_eq!(fut_inflight.await.err(), Some(MarketError::Cancelled));

    let s_after = t_waiter.await.unwrap().unwrap();
    assert!(!s_after.is_closed());
    assert_eq!(pool.active_sessions(), 1);

    pool.close_all();
    assert!(s_after.is_closed());
    assert_eq!(pool.active_sessions(), 0);
    transport.lifecycle().cancel();
}
