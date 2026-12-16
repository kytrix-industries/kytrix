use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use config::{InMemorySecretStore, VenueSettings, VenuesSnapshot};
use data_core::{
    BoxFuture, DataStream, Decimal, EvmAddress, StreamCloseReason, StreamEvent, StreamState,
    UnixMillis, data_stream_channel,
};
use futures::{SinkExt, StreamExt};
use http::{HeaderMap, Request};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use market_model::{
    Adjustment, BINANCE_SPOT, Candle, CandleQuery, CapabilityId, CapabilitySet, CatalogReader,
    ForceOrder, HyperliquidWalletSource, Instrument, ListingInfo, ListingKey, ListingStatus,
    LongShortRatioPoint, MarketDataSource, MarketError, MarketTrade, OpenInterestPoint,
    OrderBookSnapshot, OrderBookUpdate, PredictionEventDetail, PredictionEventRef,
    PredictionEventsPage, PredictionEventsQuery, PredictionLegRef, PredictionMarketRef,
    PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange, PredictionSeries,
    QuantityKind, ScopeDescriptor, StatisticsTimeFrame, StatsQuery, TakerVolumePoint, Ticker,
    TimeFrame, VenueDirectory, VenueId, VenueLoadState, VenueRoute,
    hyperliquid::{
        HyperliquidHistoricalOrder, HyperliquidLedgerEvent, HyperliquidOpenOrder,
        HyperliquidPerpetualState, HyperliquidSpotPair, HyperliquidSpotState, HyperliquidUserFill,
        HyperliquidWalletUpdate,
    },
};
use smol_str::SmolStr;
use tokio::{net::TcpListener, sync::watch};
use tokio_util::sync::CancellationToken;
use transport::{
    ProxyRule, ProxyTable, ResolvedProxy, RouteKey, SystemProxyProvider, TransportError,
    TransportHub, TransportPolicy, WsMessage,
};
use url::Url;
use yawc::frame::{Frame, OpCode};

use crate::{
    CatalogStore, HeartbeatSpec, HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter,
    MarketHub, PerpStatsAdapter, PredictionAdapter, ReconnectPolicy, VenueAdapter, VenueContext,
    WsConnKey, WsConnectionPool, ws_pool::map_transport_error,
};

struct StubSysProxy(AtomicU64);

impl SystemProxyProvider for StubSysProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        Ok(ResolvedProxy::Direct)
    }

    fn fingerprint(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

struct FullStubAdapter {
    id: VenueId,
    fail_load: AtomicBool,
    delay_load: AtomicBool,
    support_feeds: bool,
}

impl VenueAdapter for FullStubAdapter {
    fn venue_id(&self) -> VenueId {
        self.id
    }

    fn load_catalog<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        let fail = self.fail_load.load(Ordering::Relaxed);
        let delay = self.delay_load.load(Ordering::Relaxed);
        let venue = self.id;
        Box::pin(async move {
            if delay {
                tokio::select! {
                    _ = cancel.cancelled() => return Err(MarketError::Cancelled),
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
            }
            if fail {
                return Err(MarketError::Timeout);
            }
            let route = VenueRoute::new_static(venue, BINANCE_SPOT);
            let instrument = Instrument::Spot {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDT"),
                disambiguator: None,
            };
            let key = instrument.listing_key(route.clone());
            Ok(LoadedCatalog {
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
            })
        })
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
        Box::pin(async { Ok(Vec::new()) })
    }

    fn subscribe_candles<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
        _timeframe: TimeFrame,
        _adjustment: Adjustment,
    ) -> BoxFuture<'a, Result<DataStream<Candle>, MarketError>> {
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn order_book<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'a, Result<OrderBookSnapshot, MarketError>> {
        Box::pin(async move {
            Ok(OrderBookSnapshot {
                listing,
                sequence: 1,
                timestamp: UnixMillis::ZERO,
                bids: Vec::new(),
                asks: Vec::new(),
            })
        })
    }

    fn subscribe_order_book<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'a, Result<DataStream<OrderBookUpdate>, MarketError>> {
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn trades<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
        _limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MarketTrade>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn subscribe_trades<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<MarketTrade>, MarketError>> {
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn subscribe_force_orders<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
    ) -> BoxFuture<'a, Result<DataStream<ForceOrder>, MarketError>> {
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn ticker<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<Ticker, MarketError>> {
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
        Box::pin(async { Ok(Vec::new()) })
    }

    fn subscribe_ticker<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<Ticker>, MarketError>> {
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }
}

impl PerpStatsAdapter for FullStubAdapter {
    fn open_interest<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<OpenInterestPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn top_trader_account_ratio<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn top_trader_position_ratio<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn long_short_account_ratio<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn taker_volume<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<TakerVolumePoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

impl PredictionAdapter for FullStubAdapter {
    fn prediction_events<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: PredictionEventsQuery,
    ) -> BoxFuture<'a, Result<PredictionEventsPage, MarketError>> {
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
        Box::pin(async { Ok(Vec::new()) })
    }

    fn subscribe_prediction_series<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn prediction_order_book<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<PredictionOrderBook, MarketError>> {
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
        Box::pin(async { Ok(HyperliquidSpotState::default()) })
    }

    fn perpetual_state<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
        _address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidPerpetualState, MarketError>> {
        Box::pin(async { Ok(HyperliquidPerpetualState::default()) })
    }

    fn spot_pairs<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidSpotPair>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn open_orders<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
        _address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidOpenOrder>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn historical_orders<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidHistoricalOrder>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn user_fills<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
        _aggregate_by_time: bool,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidUserFill>, MarketError>> {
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
        Box::pin(async { Ok(Vec::new()) })
    }

    fn user_ledger<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
        _start: UnixMillis,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidLedgerEvent>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn subscribe_user_fills<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn subscribe_user_ledger<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async { Ok(data_stream_channel(4).1) })
    }

    fn subscribe_fast_contexts<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _routes: Vec<VenueRoute>,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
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

#[test]
fn catalog_store_and_reconnect_policy() {
    let store = CatalogStore::default();
    let gen_rx = store.subscribe_generation();
    assert_eq!(*gen_rx.borrow(), 1);
    assert_eq!(store.snapshot().generation(), 1);

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let instrument = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let loaded = LoadedCatalog {
        scopes: vec![ScopeDescriptor {
            route: route.clone(),
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        listings: vec![ListingInfo {
            key: instrument.listing_key(route),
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
    };
    let g2 = store.replace_venue(VenueId::Binance, loaded.clone());
    assert_eq!(g2, 2);
    assert_eq!(store.snapshot().listings().len(), 1);
    let g3 = store.remove_venue(VenueId::Binance);
    assert_eq!(g3, 3);
    assert!(store.snapshot().listings().is_empty());
    assert!(!format!("{loaded:?}").is_empty());
    assert_eq!(LoadedCatalog::default().listings.len(), 0);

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
    assert!(bounded.allows_attempt(1));
    assert!(!bounded.allows_attempt(2));
    assert_eq!(bounded, bounded);
    assert!(!format!("{bounded:?}").is_empty());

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
async fn ws_connection_pool_singleflight_reconnect_heartbeat_and_invalidation() {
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

    let sys = Arc::new(StubSysProxy(AtomicU64::new(11)));
    let transport = Arc::new(TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        ProxyTable::default().with_default(ProxyRule::System),
        sys.clone(),
    ));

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
        credential_generation: 1,
    };
    assert_eq!(key.clone(), key);
    assert!(!format!("{key:?}").is_empty());
    let hb = HeartbeatSpec {
        interval: Duration::from_millis(40),
        send_while_active: false,
        payload: WsMessage::Text(SmolStr::new_static("ping")),
    };
    assert_eq!(hb.clone(), hb);
    assert!(!format!("{hb:?}").is_empty());

    let route_key = RouteKey::new_static("venue:binance");
    let cancel = CancellationToken::new();

    let (r1, r2) = tokio::join!(
        pool.get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            Some(hb.clone()),
            &cancel,
        ),
        pool.get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            Some(hb),
            &cancel,
        ),
    );
    let s1 = r1.unwrap();
    let s2 = r2.unwrap();
    assert!(Arc::ptr_eq(&s1, &s2));
    assert_eq!(conns.load(Ordering::SeqCst), 1);
    assert_eq!(s1.key(), &key);
    assert_eq!(s1.route_generation(), 1);
    assert_eq!(s1.os_fingerprint(), 11);
    assert_eq!(pool.active_sessions(), 1);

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
    assert!(s1.send(WsMessage::Close).await.is_err());

    let (mut stream_parts, guard) = sub.into_parts();
    drop(guard);
    let _ = tokio::time::timeout(Duration::from_millis(50), stream_parts.recv()).await;

    let dead_sub = s1.subscribe(4, None, None).unwrap();
    let (_ds, ds_guard) = dead_sub.into_parts();
    drop(ds_guard);
    s1.send(WsMessage::Text(SmolStr::new_static("fanout-prune")))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(65)).await;

    let dead_sub2 = s1.subscribe(4, None, None).unwrap();
    let (ds2_stream, _ds2_guard) = dead_sub2.into_parts();
    drop(ds2_stream);
    s1.send(WsMessage::Text(SmolStr::new_static("fanout-prune-2")))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    drop(_ds2_guard);

    pool.invalidate_stale(1, Some(11), Some((VenueId::Binance, 1)));
    assert_eq!(pool.active_sessions(), 1);
    pool.invalidate_stale(1, Some(11), Some((VenueId::Binance, 2)));
    assert_eq!(pool.active_sessions(), 0);
    assert!(s1.is_closed());
    assert!(s1.subscribe(4, None, None).is_err());

    let s_drop_rx = pool
        .get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let _ = s_drop_rx
        .send(WsMessage::Text(SmolStr::new_static("hi")))
        .await;
    pool.invalidate_stale(99, None, None);
    drop(s_drop_rx);
    tokio::time::sleep(Duration::from_millis(20)).await;

    let slow_recon_pool = WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy {
            initial_delay: Duration::from_millis(250),
            max_delay: Duration::from_millis(250),
            max_attempts: Some(3),
        },
    );
    drop_first.store(true, Ordering::SeqCst);
    let s_rec = slow_recon_pool
        .get_or_connect(
            key.clone(),
            route_key.clone(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let _ = s_rec
        .send(WsMessage::Text(SmolStr::new_static("trigger-drop")))
        .await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        s_rec
            .send(WsMessage::Text(SmolStr::new_static("during-rec")))
            .await
            .is_err()
    );
    let sub_rec = s_rec.subscribe(4, None, None).unwrap();
    let (_sr, guard_rec) = sub_rec.into_parts();
    drop(guard_rec);
    tokio::time::sleep(Duration::from_millis(20)).await;
    s_rec.close();
    tokio::time::sleep(Duration::from_millis(20)).await;

    drop_first.store(true, Ordering::SeqCst);
    let s_rec_drop = slow_recon_pool
        .get_or_connect(
            WsConnKey {
                credential_generation: 9,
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
    tokio::time::sleep(Duration::from_millis(40)).await;
    slow_recon_pool.close_all();
    drop(s_rec_drop);
    tokio::time::sleep(Duration::from_millis(20)).await;

    let bad_key = WsConnKey {
        venue: VenueId::Binance,
        scope: SmolStr::new_static("spot"),
        url: SmolStr::new_static(":::bad-url"),
        credential_generation: 1,
    };
    assert!(
        pool.get_or_connect(bad_key, route_key.clone(), HeaderMap::new(), None, &cancel)
            .await
            .is_err()
    );

    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);
    let dead_key = WsConnKey {
        venue: VenueId::Okx,
        scope: SmolStr::new_static("spot"),
        url: SmolStr::new(format!("ws://{closed_addr}/ws")),
        credential_generation: 1,
    };
    assert!(
        pool.get_or_connect(dead_key, route_key.clone(), HeaderMap::new(), None, &cancel)
            .await
            .is_err()
    );
    pool.invalidate_stale(1, None, None);
    pool.close_all();

    let zero_retry_pool = WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy {
            initial_delay: Duration::from_millis(5),
            max_delay: Duration::from_millis(5),
            max_attempts: Some(0),
        },
    );
    drop_first.store(true, Ordering::SeqCst);
    let s_drop = zero_retry_pool
        .get_or_connect(
            key.clone(),
            route_key.clone(),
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
    for _ in 0..8 {
        if let Ok(Some(StreamEvent::Status(StreamState::Closed(StreamCloseReason::Disconnected)))) =
            tokio::time::timeout(Duration::from_millis(200), sub_drop.stream_mut().recv()).await
        {
            saw_closed = true;
            break;
        }
    }
    assert!(saw_closed);

    let s_close_all = zero_retry_pool
        .get_or_connect(
            WsConnKey {
                credential_generation: 2,
                ..key.clone()
            },
            route_key,
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    zero_retry_pool.close_all();
    assert!(s_close_all.is_closed());
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert_eq!(
        s_close_all
            .send(WsMessage::Text(SmolStr::new_static("after-close")))
            .await,
        Err(MarketError::ServiceClosed)
    );
}

#[tokio::test]
async fn market_hub_dispatch_loading_and_config_watch() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let (venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
    }));
    let secrets: Arc<dyn config::SecretStore> = Arc::new(InMemorySecretStore::new());

    let binance = Arc::new(FullStubAdapter {
        id: VenueId::Binance,
        fail_load: AtomicBool::new(false),
        delay_load: AtomicBool::new(false),
        support_feeds: true,
    });
    let longbridge = Arc::new(FullStubAdapter {
        id: VenueId::Longbridge,
        fail_load: AtomicBool::new(false),
        delay_load: AtomicBool::new(false),
        support_feeds: false,
    });

    let hub = Arc::new(MarketHub::new(
        rt.clone(),
        Arc::clone(&transport),
        venues_rx,
        secrets,
        vec![binance.clone(), longbridge.clone()],
        ReconnectPolicy::default(),
    ));

    let _ = hub.context();
    let _ = hub.ws_pool();
    assert_eq!(hub.venues(), vec![VenueId::Binance, VenueId::Longbridge]);
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);
    assert!(!hub.needs_credentials(VenueId::Binance));
    assert!(hub.needs_credentials(VenueId::Longbridge));
    let _states_rx = hub.subscribe_states();
    let _gen_rx = hub.subscribe_generation();
    let metrics_rx = hub.subscribe_ws_metrics();
    assert!(metrics_rx.borrow().is_empty());
    hub.ws_pool()
        .upsert_external_metric(data_core::WsConnectionMetrics {
            id: SmolStr::new_static("longbridge:us"),
            label: SmolStr::new_static("Longbridge"),
            short_label: SmolStr::new_static("LB"),
            scope: SmolStr::new_static("US"),
            state: data_core::WsConnectionState::Connected,
            rtt_ms: Some(12),
            updated_at: UnixMillis::now(),
        });
    assert_eq!(metrics_rx.borrow().len(), 1);
    hub.ws_pool().remove_external_metric("longbridge:us");
    hub.ws_pool().remove_external_metric("missing");
    assert!(metrics_rx.borrow().is_empty());

    assert!(matches!(
        hub.load(VenueId::Longbridge).await,
        Err(MarketError::CredentialsRequired(VenueId::Longbridge))
    ));
    assert!(matches!(
        hub.load(VenueId::Okx).await,
        Err(MarketError::VenueNotLoaded(VenueId::Okx))
    ));

    hub.load(VenueId::Binance).await.unwrap();
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loaded);
    assert_eq!(hub.snapshot().listings().len(), 1);

    binance.fail_load.store(true, Ordering::Relaxed);
    assert_eq!(hub.load(VenueId::Binance).await, Err(MarketError::Timeout));
    assert!(matches!(
        hub.venue_state(VenueId::Binance),
        VenueLoadState::Failed(MarketError::Timeout)
    ));

    binance.fail_load.store(false, Ordering::Relaxed);
    binance.delay_load.store(true, Ordering::Relaxed);
    let hub_c = Arc::clone(&hub);
    let t1 = rt.spawn(async move { hub_c.load(VenueId::Binance).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let hub_c2 = Arc::clone(&hub);
    let t2 = rt.spawn(async move { hub_c2.load(VenueId::Binance).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    hub.cancel_load(VenueId::Binance);
    assert_eq!(t1.await.unwrap(), Err(MarketError::Cancelled));
    assert_eq!(t2.await.unwrap(), Err(MarketError::Cancelled));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);

    let b_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let lb_route = VenueRoute::new_static(VenueId::Longbridge, "us");
    let key = ListingKey::new(b_route.clone(), "BTC/USDT");
    let lb_key = ListingKey::new(lb_route.clone(), "AAPL/USD");

    assert_eq!(
        hub.supported_timeframes(&b_route).unwrap(),
        vec![TimeFrame::Minute1]
    );
    assert_eq!(
        hub.supported_adjustments(&b_route).unwrap(),
        vec![Adjustment::None]
    );
    assert_eq!(hub.order_book_depth(&b_route).unwrap(), 100);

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
        listing: key.clone(),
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
    hub.subscribe_prediction_order_book(ev_ref.clone(), vec![leg_ref.clone()], leg_ref.clone())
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
    hub.subscribe_fast_contexts(vec![b_route.clone()])
        .await
        .unwrap();

    let okx_route = VenueRoute::new_static(VenueId::Okx, "spot");
    let okx_key = ListingKey::new(okx_route.clone(), "BTC/USDT");
    assert!(hub.supported_timeframes(&okx_route).is_err());
    assert!(hub.supported_adjustments(&okx_route).is_err());
    assert!(hub.order_book_depth(&okx_route).is_err());
    hub.cancel_load(VenueId::Okx);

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
    assert!(hub.all_tickers(okx_route.clone()).await.is_err());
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
    assert!(hub.historical_orders(Vec::new(), addr).await.is_err());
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

    let _ = transport.router().update_table(ProxyTable::default());
    let _ = venues_tx.send(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 2,
    }));
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!hub.needs_credentials(VenueId::Longbridge));
    transport.lifecycle().cancel();
    tokio::time::sleep(Duration::from_millis(20)).await;
}

#[tokio::test]
async fn ws_pool_metrics_tracks_rtt_for_all_venues() {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let drop_first = Arc::new(AtomicBool::new(false));
    let addr = spawn_ws_server(
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::clone(&drop_first),
    )
    .await;

    let pool = WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy::default(),
    );
    let rx = pool.subscribe_metrics();
    let cancel = CancellationToken::new();
    let route_key = RouteKey::new_static("test");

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
        let key = WsConnKey {
            venue,
            scope: SmolStr::new_static(scope),
            url: SmolStr::new(format!("ws://{addr}/ws")),
            credential_generation: 1,
        };
        let _s = pool
            .get_or_connect(
                key,
                route_key.clone(),
                HeaderMap::new(),
                Some(HeartbeatSpec {
                    interval: Duration::from_millis(15),
                    send_while_active: true,
                    payload,
                }),
                &cancel,
            )
            .await
            .unwrap();
    }

    tokio::time::sleep(Duration::from_millis(90)).await;
    let snap = rx.borrow().clone();
    assert_eq!(snap.len(), 5);
    assert!(snap.iter().any(|m| m.rtt_ms.is_some()));

    pool.close_all();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(rx.borrow().is_empty());
}
