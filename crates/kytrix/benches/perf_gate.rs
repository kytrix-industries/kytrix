use std::{
    convert::Infallible,
    hint::black_box,
    net::SocketAddr,
    path::Path,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

use bytes::Bytes;
use config::{
    hub::{ConfigHub, VenuesSnapshot},
    schema::{AppConfig, NamedProxyConfig, ProxyProtocol, ProxyRoute, VenueSettings},
    secret::{InMemorySecretStore, SecretStore},
};
use data_core::{
    decimal::parse_decimal,
    download::{
        BoxFuture, DownloadFailure, DownloadId, DownloadManager, DownloadRequest, DownloadTask,
        ReleaseFetchError, ReleaseFetcher, ReleaseFormat, ReleaseManifest,
    },
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use futures::{SinkExt, StreamExt};
use http::HeaderMap;
use hyper::{
    body::{Body, Frame as HyperFrame, Incoming, SizeHint},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use jiff::{Timestamp, tz::TimeZone};
use kytrix::{
    app::{
        ai_runtime::SwappableLocalTranslator,
        services::{ROUTE_BINANCE, ShellServices},
        shell::ShellApp,
    },
    selector::{prediction::PredictionSelector, trading::TradingSelector},
    updater::{
        controller::UpdaterController,
        install::{InstallError, InstallerBackend},
    },
};
use kytrix_model::{
    memory::InMemoryKytrixHub,
    ports::{KytrixAuthService, KytrixDataSource, MediaStore},
};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{
        CatalogSnapshot, Instrument, InstrumentKind, InstrumentSelection, ListingInfo, ListingKey,
        ListingStatus, QuantityKind,
    },
    market::{Adjustment, TimeFrame},
    memory::InMemoryMarketHub,
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventRef, PredictionEventsPage,
        PredictionOptionSummary,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        LONGBRIDGE_US, OKX_SPOT, OKX_SWAP, POLYMARKET_PREDICT, ScopeDescriptor, VenueId,
        VenueRoute,
    },
};
use market_runtime::{
    adapter::{
        HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
        PredictionAdapter, VenueAdapter, VenueContext,
    },
    hub::MarketHub,
    ws_pool::{ReconnectPolicy, WsConnKey, WsConnectionPool},
};
use parking_lot::Mutex;
use semver::Version;
use smol_str::{SmolStr, format_smolstr};
use tempfile::TempDir;
use tokio::{net::TcpListener, runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::HttpProfile,
    hub::{TransportHub, TransportPolicy},
    proxy::router::{
        ProxyEndpoint, ProxyRouter, ProxyRule, ProxyTable, ResolvedProxy, RouteCheck, RouteKey,
        Socks5Endpoint, SystemProxyProvider,
    },
    rtt::{RttFilter, WsRttAction, WsRttConfig, WsRttProber},
};
use ui::{
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, px},
    perf::PerfSuite,
    runtime::types::Dispatcher,
    theme::Theme,
};
use url::Url;
use widget::{
    descriptor::{InstrumentCapabilitySpec, InstrumentKindFilter},
    instrument_tabs::{DefaultTabConfig, InstrumentTabsConfig},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
    services::{InstrumentPickerPurpose, InstrumentPickerRequest},
};
use yawc::frame::{Frame, OpCode};

struct BenchCountingSysProxy {
    resolve_calls: AtomicUsize,
}

impl BenchCountingSysProxy {
    fn new() -> Self {
        Self {
            resolve_calls: AtomicUsize::new(0),
        }
    }

    fn resolve_calls(&self) -> usize {
        self.resolve_calls.load(Ordering::Relaxed)
    }
}

impl SystemProxyProvider for BenchCountingSysProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        self.resolve_calls.fetch_add(1, Ordering::Relaxed);
        Ok(ResolvedProxy::Direct)
    }

    fn fingerprint(&self) -> u64 {
        1
    }
}

struct BenchEmptyBody;

impl Body for BenchEmptyBody {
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

async fn spawn_bench_ws_server(
    rt: Handle,
    cancel: CancellationToken,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind bench ws");
    let addr = listener.local_addr().expect("bench ws addr");
    let accept_rt = rt.clone();
    let handle = rt.spawn(async move {
        loop {
            let stream = tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            let conn_rt = accept_rt.clone();
            let conn_cancel = cancel.clone();
            accept_rt.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: hyper::Request<Incoming>| {
                            let conn_rt = conn_rt.clone();
                            let conn_cancel = conn_cancel.clone();
                            async move {
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req)
                                    .expect("bench ws upgrade");
                                conn_rt.spawn(async move {
                                    let Ok(mut ws) = fut.await else {
                                        return;
                                    };
                                    loop {
                                        tokio::select! {
                                            biased;
                                            _ = conn_cancel.cancelled() => break,
                                            next = ws.next() => {
                                                let Some(frame) = next else {
                                                    break;
                                                };
                                                if frame.opcode() == OpCode::Close {
                                                    break;
                                                }
                                                if frame.opcode() == OpCode::Ping {
                                                    let _ = ws.send(Frame::pong(frame.into_payload())).await;
                                                }
                                            }
                                        }
                                    }
                                });
                                Ok::<_, hyper::Error>(resp.map(|_| BenchEmptyBody))
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });
    (addr, handle)
}

struct StubReleaseFetcher;

impl ReleaseFetcher for StubReleaseFetcher {
    fn fetch_latest<'a>(
        &'a self,
        _current_version: &'a Version,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<ReleaseManifest>, ReleaseFetchError>> {
        Box::pin(async { Ok(None) })
    }
}

struct StubDownloadManager {
    tx: watch::Sender<Arc<[DownloadTask]>>,
}

impl StubDownloadManager {
    fn new() -> Self {
        let (tx, _) = watch::channel(Arc::from(Vec::<DownloadTask>::new()));
        Self { tx }
    }
}

impl DownloadManager for StubDownloadManager {
    fn enqueue(&self, request: DownloadRequest) -> BoxFuture<'_, Result<(), DownloadFailure>> {
        let _ = request.id;
        Box::pin(async { Ok(()) })
    }

    fn pause(&self, _id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn resume(&self, _id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn delete(&self, _id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn tasks(&self) -> Vec<DownloadTask> {
        Vec::new()
    }

    fn subscribe(&self) -> watch::Receiver<Arc<[DownloadTask]>> {
        self.tx.subscribe()
    }
}

struct StubInstallerBackend;

impl InstallerBackend for StubInstallerBackend {
    fn is_supported(&self, _format: ReleaseFormat) -> bool {
        true
    }

    fn install(&self, _installer_path: &Path, _format: ReleaseFormat) -> Result<(), InstallError> {
        Ok(())
    }
}

struct CatalogOnlyStubAdapter {
    id: VenueId,
    catalog: LoadedCatalog,
}

impl VenueAdapter for CatalogOnlyStubAdapter {
    fn venue_id(&self) -> VenueId {
        self.id
    }

    fn load_catalog<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        let out = self.catalog.clone();
        Box::pin(async move { Ok(out) })
    }

    fn disconnect(&self) {}

    fn supported_timeframes(&self, _route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        Ok(vec![TimeFrame::Minute1])
    }

    fn supported_adjustments(&self, _route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        Ok(vec![Adjustment::None])
    }

    fn order_book_depth(&self, _route: &VenueRoute) -> Result<u16, MarketError> {
        Ok(20)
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

fn spot_caps() -> CapabilitySet {
    CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::OrderBook)
        .with(CapabilityId::MarketTrade)
        .with(CapabilityId::Tickers)
        .with(CapabilityId::AllTickers)
}

fn perp_caps() -> CapabilitySet {
    spot_caps()
        .with(CapabilityId::OpenInterest)
        .with(CapabilityId::TopTraderAccountRatio)
        .with(CapabilityId::TopTraderPositionRatio)
        .with(CapabilityId::LongShortAccountRatio)
        .with(CapabilityId::TakerVolume)
        .with(CapabilityId::ForceOrder)
}

fn make_listing(
    route: VenueRoute,
    native_symbol: &str,
    base: &str,
    quote: &str,
    kind: InstrumentKind,
) -> ListingInfo {
    let instrument = match kind {
        InstrumentKind::Perpetual => Instrument::Perpetual {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            settle: SmolStr::new(quote),
        },
        _ => Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            disambiguator: None,
        },
    };
    ListingInfo {
        key: instrument.listing_key(route),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(native_symbol),
        price_tick: parse_decimal("0.01").expect("dec"),
        qty_step: parse_decimal("0.001").expect("dec"),
        contract_size: (kind == InstrumentKind::Perpetual)
            .then(|| parse_decimal("1").expect("dec")),
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: if kind == InstrumentKind::Perpetual {
            perp_caps()
        } else {
            spot_caps()
        },
    }
}

fn build_2k_listings_for_venue(
    venue: VenueId,
    spot_scope: &'static str,
    perp_scope: &'static str,
    count: usize,
) -> (Vec<ScopeDescriptor>, Vec<ListingInfo>) {
    let spot_route = VenueRoute::new_static(venue, spot_scope);
    let perp_route = VenueRoute::new_static(venue, perp_scope);
    let scopes = vec![
        ScopeDescriptor {
            route: spot_route.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: perp_route.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
    ];
    let prefixes = ["BTC", "ETH", "SOL", "ADA", "DOGE", "XRP", "AVAX", "LINK"];
    let mut listings = Vec::with_capacity(count);
    for i in 0..count {
        let prefix = prefixes[i % prefixes.len()];
        let base = format_smolstr!("{prefix}{i}");
        let is_perp = i % 2 == 1;
        let route = if is_perp {
            perp_route.clone()
        } else {
            spot_route.clone()
        };
        let kind = if is_perp {
            InstrumentKind::Perpetual
        } else {
            InstrumentKind::Spot
        };
        let native = format_smolstr!("{base}USDT");
        listings.push(make_listing(
            route,
            native.as_str(),
            base.as_str(),
            "USDT",
            kind,
        ));
    }
    (scopes, listings)
}

fn build_2k_catalog() -> (Vec<ScopeDescriptor>, Vec<ListingInfo>) {
    let (mut scopes, mut listings) =
        build_2k_listings_for_venue(VenueId::Binance, BINANCE_SPOT, BINANCE_USD_M_PERP, 1_500);
    let (okx_scopes, okx_listings) =
        build_2k_listings_for_venue(VenueId::Okx, OKX_SPOT, OKX_SWAP, 500);
    scopes.extend(okx_scopes);
    listings.extend(okx_listings);
    (scopes, listings)
}

fn ws_metric(
    id: &'static str,
    label: &'static str,
    scope: &'static str,
    state: WsConnectionState,
    rtt_ms: Option<u32>,
) -> WsConnectionMetrics {
    WsConnectionMetrics {
        id: SmolStr::new_static(id),
        label: SmolStr::new_static(label),
        short_label: SmolStr::new_static(label),
        scope: SmolStr::new_static(scope),
        kind: WsMetricKind::ActiveStream,
        state,
        rtt_ms,
        updated_at: UnixMillis::new(1_784_125_800_000).expect("ts"),
    }
}

fn make_ws_burst(base_rtt: u32) -> Arc<[WsConnectionMetrics]> {
    Arc::from(vec![
        ws_metric(
            "binance:spot",
            "Binance",
            "spot",
            WsConnectionState::Connected,
            Some(base_rtt),
        ),
        ws_metric(
            "binance:usdm",
            "Binance",
            "usd-m",
            WsConnectionState::Connected,
            Some(base_rtt + 12),
        ),
        ws_metric(
            "okx:spot",
            "OKX",
            "spot",
            WsConnectionState::Connected,
            Some(base_rtt + 4),
        ),
        ws_metric(
            "okx:swap",
            "OKX",
            "swap",
            WsConnectionState::Connected,
            Some(base_rtt + 19),
        ),
        ws_metric(
            "hyperliquid:perp",
            "Hyperliquid",
            "perp",
            WsConnectionState::Connected,
            Some(base_rtt + 27),
        ),
        ws_metric(
            "hyperliquid:spot",
            "Hyperliquid",
            "spot",
            WsConnectionState::Connected,
            Some(base_rtt + 9),
        ),
        ws_metric(
            "longbridge:us",
            "Longbridge",
            "us",
            WsConnectionState::Connected,
            Some(base_rtt + 33),
        ),
        ws_metric(
            "polymarket:predict",
            "Polymarket",
            "predict",
            WsConnectionState::Connected,
            Some(base_rtt + 15),
        ),
    ])
}

fn make_4pane_workspace() -> WorkspacesDocument {
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let sel_btc = InstrumentSelection::new(ListingKey::new(binance_spot, "BTC0/USDT"));
    let sel_eth = InstrumentSelection::new(ListingKey::new(okx_swap, "ETH1/USDT:USDT"));

    let candle_cfg = VersionedWidgetConfig::encode(
        &InstrumentTabsConfig::<DefaultTabConfig>::single(sel_btc.clone()),
    )
    .expect("encode");
    let ob_cfg =
        VersionedWidgetConfig::encode(&InstrumentTabsConfig::<DefaultTabConfig>::single(sel_eth))
            .expect("encode");
    let trades_cfg =
        VersionedWidgetConfig::encode(&InstrumentTabsConfig::<DefaultTabConfig>::single(sel_btc))
            .expect("encode");

    let layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::HALF,
        head: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: PaneId::new_static("p-candle"),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.candlestick"),
                        config: Some(candle_cfg),
                    },
                    follow_group: None,
                },
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: PaneId::new_static("p-ob"),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.order_book"),
                        config: Some(ob_cfg),
                    },
                    follow_group: None,
                },
            }),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: PaneId::new_static("p-trades"),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.market_trades"),
                        config: Some(trades_cfg),
                    },
                    follow_group: None,
                },
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec::widget("kytrix.watchlist", None),
            }),
        }),
    };

    let ws_id = WorkspaceId::new_static("ws-4pane");
    WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("4-Pane"),
            layout,
        }],
        widget_defaults: Default::default(),
    }
}

fn split_balanced(panes: Vec<PaneSpec>) -> WorkspaceLayout {
    if panes.len() == 1 {
        return WorkspaceLayout::Pane {
            pane: panes.into_iter().next().expect("pane"),
        };
    }
    let mid = panes.len() / 2;
    let mut left = panes;
    let right = left.split_off(mid);
    let orientation = if left.len().is_multiple_of(2) {
        SplitOrientation::Horizontal
    } else {
        SplitOrientation::Vertical
    };
    WorkspaceLayout::Split {
        orientation,
        ratio: SplitRatio::HALF,
        head: Box::new(split_balanced(left)),
        tail: Box::new(split_balanced(right)),
    }
}

fn make_12pane_workspace() -> WorkspacesDocument {
    let routes = [
        (
            "kytrix.candlestick",
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            "BTC/USDT",
        ),
        (
            "kytrix.order_book",
            VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            "BTC/USDT:USDT",
        ),
        (
            "kytrix.market_trades",
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            "BTC/USDC:USDC",
        ),
        (
            "kytrix.perpetual_metrics",
            VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            "ETH/USDT:USDT",
        ),
        (
            "kytrix.candlestick",
            VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US),
            "AAPL/USD",
        ),
        (
            "kytrix.order_book",
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            "SOL/USDT",
        ),
        (
            "kytrix.market_trades",
            VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
            "ETH/USDT",
        ),
        (
            "kytrix.perpetual_metrics",
            VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            "SOL/USDT:USDT",
        ),
    ];
    let mut panes = Vec::with_capacity(12);
    for (idx, (widget_id, route, sym)) in routes.into_iter().enumerate() {
        let cfg = VersionedWidgetConfig::encode(&InstrumentTabsConfig::<DefaultTabConfig>::single(
            InstrumentSelection::new(ListingKey::new(route, sym)),
        ))
        .expect("encode");
        panes.push(PaneSpec {
            id: PaneId::new(format_smolstr!("p12-{idx}")),
            content: PaneContentSpec::Widget {
                widget_id: SmolStr::new_static(widget_id),
                config: Some(cfg),
            },
            follow_group: None,
        });
    }
    panes.push(PaneSpec {
        id: PaneId::new_static("p12-8"),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.watchlist"),
            config: None,
        },
        follow_group: None,
    });
    panes.push(PaneSpec {
        id: PaneId::new_static("p12-9"),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.liquidations"),
            config: None,
        },
        follow_group: None,
    });
    panes.push(PaneSpec {
        id: PaneId::new_static("p12-10"),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.volume_heatmap"),
            config: None,
        },
        follow_group: None,
    });
    panes.push(PaneSpec {
        id: PaneId::new_static("p12-11"),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.prediction_market"),
            config: None,
        },
        follow_group: None,
    });

    let ws_id = WorkspaceId::new_static("ws-12pane");
    WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("12-Pane"),
            layout: split_balanced(panes),
        }],
        widget_defaults: Default::default(),
    }
}

struct BenchShell {
    _tmp: TempDir,
    _rt: tokio::runtime::Runtime,
    headless: HeadlessApp,
    win_id: ui::tree::WindowId,
    shell: ShellApp,
    services: ShellServices,
    market: Arc<InMemoryMarketHub>,
    market_ws_tx: watch::Sender<Arc<[WsConnectionMetrics]>>,
    kytrix_ws_tx: watch::Sender<Option<WsConnectionMetrics>>,
}

impl BenchShell {
    fn new(doc: WorkspacesDocument, setup_market: impl FnOnce(&InMemoryMarketHub)) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("config.json");
        let ws_path = tmp.path().join("workspaces.json");
        std::fs::write(
            &ws_path,
            serde_json::to_string(&doc).expect("serialize workspaces"),
        )
        .expect("write workspaces");

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("rt");
        let handle = rt.handle().clone();

        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let (config_hub, config_recovery) =
            ConfigHub::open_at(cfg_path, Arc::clone(&secrets)).expect("config hub");
        let config = Arc::new(config_hub);
        let _ = config.update(|cfg: &mut AppConfig| {
            cfg.network.proxies.insert(
                SmolStr::new_static("hk-edge"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Http,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 7890,
                    username: None,
                    has_password: false,
                    resolve_dns_at_remote: true,
                },
            );
            cfg.network.route_overrides.insert(
                SmolStr::new_static(ROUTE_BINANCE),
                ProxyRoute::Named {
                    name: SmolStr::new_static("hk-edge"),
                },
            );
            Ok(())
        });

        let market = Arc::new(InMemoryMarketHub::new());
        setup_market(&market);
        let kytrix = Arc::new(InMemoryKytrixHub::new());
        let downloads: Arc<dyn DownloadManager> = Arc::new(StubDownloadManager::new());
        let fetcher: Arc<dyn ReleaseFetcher> = Arc::new(StubReleaseFetcher);
        let installer: Arc<dyn InstallerBackend> = Arc::new(StubInstallerBackend);
        let updater = UpdaterController::new(
            handle.clone(),
            Version::new(0, 0, 3),
            fetcher,
            Arc::clone(&downloads),
            installer,
        );
        let ai_translator = SwappableLocalTranslator::new(handle.clone());
        let (market_ws_tx, market_ws_metrics) =
            watch::channel(Arc::from(Vec::<WsConnectionMetrics>::new()));
        let (kytrix_ws_tx, kytrix_ws_metrics) = watch::channel(None);
        let clock_ts: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");

        let services = ShellServices {
            runtime: handle,
            clock: Arc::new(move || clock_ts),
            local_time_zone: TimeZone::UTC,
            config,
            config_recovery,
            workspaces_path: ws_path,
            secrets,
            transport: None,
            venue_directory: Arc::clone(&market) as Arc<dyn VenueDirectory>,
            catalog: Arc::clone(&market) as Arc<dyn CatalogReader>,
            market_data: Arc::clone(&market) as Arc<dyn MarketDataSource>,
            hl_wallet: Arc::clone(&market) as Arc<dyn HyperliquidWalletSource>,
            auth: Arc::clone(&kytrix) as Arc<dyn KytrixAuthService>,
            kytrix_data: Arc::clone(&kytrix) as Arc<dyn KytrixDataSource>,
            media_store: Arc::clone(&kytrix) as Arc<dyn MediaStore>,
            downloads,
            updater,
            ai_translator,
            market_ws_metrics,
            kytrix_ws_metrics,
        };

        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let win_id = headless
            .create_window(
                "Kytrix Perf Gate",
                LogicalSize::new(px(1440.0), px(820.0)),
                ui::math::ScaleFactor::ONE,
            )
            .expect("win");
        let dispatcher = Dispatcher::new();
        let shell = {
            let (win, reactive) = headless
                .window_and_reactive_mut(win_id)
                .expect("window + reactive");
            ShellApp::mount(win, reactive, services.clone(), dispatcher, None)
        };

        Self {
            _tmp: tmp,
            _rt: rt,
            headless,
            win_id,
            shell,
            services,
            market,
            market_ws_tx,
            kytrix_ws_tx,
        }
    }

    fn step_ms(&mut self, dt_ms: f64) -> ui::app::FrameOutcome {
        {
            let (win, reactive) = self
                .headless
                .window_and_reactive_mut(self.win_id)
                .expect("win");
            self.shell.tick_frame(win, reactive, dt_ms / 1000.0);
        }
        self.headless
            .step_window(self.win_id, dt_ms)
            .expect("step window")
    }

    fn pump_idle(&mut self) {
        for _ in 0..32 {
            let out = self.step_ms(16.6);
            if out.idle {
                break;
            }
        }
    }
}

fn prediction_events_page(route: VenueRoute) -> PredictionEventsPage {
    let cats = [
        ("macro", "Macro"),
        ("crypto", "Crypto"),
        ("politics", "Politics"),
        ("sports", "Sports"),
    ];
    let categories: Vec<PredictionCategory> = cats
        .iter()
        .map(|(k, l)| PredictionCategory {
            key: SmolStr::new_static(k),
            label: SmolStr::new_static(l),
        })
        .collect();
    let events = (0..12)
        .map(|i| PredictionEventCard {
            event: PredictionEventRef {
                route: route.clone(),
                event_id: format_smolstr!("ev-{i}"),
            },
            title: format_smolstr!("Prediction Event Title {i}"),
            category: categories[i % categories.len()].clone(),
            end_time: UnixMillis::new(1_785_500_000_000),
            volume: Some(parse_decimal("1250000").expect("dec")),
            liquidity: Some(parse_decimal("240000").expect("dec")),
            options: vec![
                PredictionOptionSummary {
                    label: SmolStr::new_static("Yes"),
                    probability: Some(parse_decimal("0.62").expect("dec")),
                },
                PredictionOptionSummary {
                    label: SmolStr::new_static("No"),
                    probability: Some(parse_decimal("0.38").expect("dec")),
                },
            ],
        })
        .collect();
    PredictionEventsPage {
        events,
        categories,
        next_cursor: None,
    }
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let (scopes_2k, listings_2k) = build_2k_catalog();
    let mut bench_shell = BenchShell::new(make_4pane_workspace(), |market| {
        market.set_catalog(scopes_2k.clone(), listings_2k.clone());
        market.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
        market.set_venue_state(VenueId::Okx, VenueLoadState::Loaded);
    });
    let _ = bench_shell.market_ws_tx.send(make_ws_burst(20));
    let _ = bench_shell.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Connected,
        Some(14),
    )));
    bench_shell.pump_idle();

    let backend_name = bench_shell
        .headless
        .window(bench_shell.win_id)
        .expect("win")
        .last_render_stats()
        .backend_name;
    let mut suite = PerfSuite::new(backend_name);

    suite.measure_batched_us("kytrix_shell_idle_tick_us", 10, 81, 25.0, || {
        let out = bench_shell.step_ms(16.6);
        black_box(out.did_paint);
    });

    let theme = bench_shell
        .shell
        .host()
        .current_theme(bench_shell.headless.reactive());
    let tr = bench_shell.shell.host().language.translate().clone();
    let mut burst_idx = 0u32;
    suite.measure_batched_us("kytrix_statusbar_ws_rtt_burst_us", 10, 81, 25.0, || {
        burst_idx = (burst_idx + 1) % 30;
        let _ = bench_shell.market_ws_tx.send(make_ws_burst(18 + burst_idx));
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        let dirty = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
        black_box(dirty);
    });
    bench_shell.pump_idle();

    let conn_rounds = if cfg!(debug_assertions) { 3 } else { 15 };
    suite.measure_probe_us("kytrix_connection_center_open_sync_us", 300.0, || {
        let mut samples = Vec::with_capacity(conn_rounds);
        for r in 0..conn_rounds {
            bench_shell.shell.statusbar_mut().close_popovers();
            {
                let win = bench_shell
                    .headless
                    .window_mut(bench_shell.win_id)
                    .expect("win");
                let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
            }
            for _ in 0..16 {
                let _ = bench_shell.headless.step_window(bench_shell.win_id, 20.0);
            }
            let t0 = Instant::now();
            bench_shell
                .shell
                .statusbar_mut()
                .toggle_connection_popover();
            let dirty = {
                let win = bench_shell
                    .headless
                    .window_mut(bench_shell.win_id)
                    .expect("win");
                bench_shell.shell.statusbar_mut().sync(win, &theme, &tr)
            };
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            black_box(dirty);
            if r >= 2 || conn_rounds <= 3 {
                samples.push(elapsed_us);
            }
        }
        bench_shell.shell.statusbar_mut().close_popovers();
        {
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
        }
        bench_shell.pump_idle();
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    for v in VenueId::ALL {
        bench_shell
            .market
            .set_venue_state(v, VenueLoadState::Loaded);
    }
    bench_shell
        .shell
        .statusbar_mut()
        .toggle_connection_popover();
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
    }
    bench_shell.pump_idle();
    assert!(bench_shell.shell.statusbar().connection_popover_open());
    assert_eq!(
        bench_shell.shell.statusbar().loaded_venue_count(),
        VenueId::ALL.len()
    );
    let _ = bench_shell.market_ws_tx.send(make_ws_burst(18));
    let _ = bench_shell.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Connected,
        Some(12),
    )));
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        assert!(bench_shell.shell.statusbar_mut().sync(win, &theme, &tr));
    }
    let mut open_burst_idx = 0u32;
    suite.measure_batched_us(
        "kytrix_connection_center_open_ws_rtt_burst_us",
        10,
        81,
        40.0,
        || {
            open_burst_idx = (open_burst_idx + 1) % 30;
            let _ = bench_shell
                .market_ws_tx
                .send(make_ws_burst(18 + open_burst_idx));
            let _ = bench_shell.kytrix_ws_tx.send(Some(ws_metric(
                "kytrix:ws",
                "Kytrix",
                "cloud",
                WsConnectionState::Connected,
                Some(12 + open_burst_idx),
            )));
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            let dirty = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
            black_box(dirty);
        },
    );
    assert!(bench_shell.shell.statusbar().connection_popover_open());
    bench_shell.shell.statusbar_mut().close_popovers();
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
    }
    bench_shell.pump_idle();

    let binance_2k_only = {
        let (sc, ls) =
            build_2k_listings_for_venue(VenueId::Binance, BINANCE_SPOT, BINANCE_USD_M_PERP, 2_000);
        Arc::new(CatalogSnapshot::new(9, sc, ls))
    };
    let trading_hub = Arc::new(InMemoryMarketHub::new());
    trading_hub.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    trading_hub.set_venue_state(VenueId::Okx, VenueLoadState::Unloaded);

    let mut trading_selector = TradingSelector::new(
        InstrumentPickerRequest {
            pane_id: PaneId::new_static("bench-trading"),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::Candlesticks,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        binance_2k_only,
        trading_hub as Arc<dyn VenueDirectory>,
        bench_shell.services.config.current().network.clone(),
        tr.clone(),
        Box::new(|_| {}),
    );
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        trading_selector.rebuild(win, &theme, &tr);
    }

    let queries = [
        SmolStr::new_static("BTC"),
        SmolStr::new_static("ETH"),
        SmolStr::new_static("SOL"),
        SmolStr::new_static("ADA"),
        SmolStr::new_static("DOGE"),
        SmolStr::new_static(""),
    ];
    let mut q_idx = 0usize;
    suite.measure_us("kytrix_trading_selector_filter_2k_us", 5, 31, 600.0, || {
        q_idx = (q_idx + 1) % queries.len();
        trading_selector.set_query(queries[q_idx].clone());
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        trading_selector.rebuild(win, &theme, &tr);
        black_box(trading_selector.filtered_listings().len());
    });

    let binance_spot_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let mut toggle_unloaded = false;
    suite.measure_us(
        "kytrix_trading_selector_venue_switch_us",
        5,
        31,
        600.0,
        || {
            toggle_unloaded = !toggle_unloaded;
            if toggle_unloaded {
                trading_selector.select_unloaded_venue(VenueId::Okx);
            } else {
                trading_selector.select_scope(binance_spot_route.clone());
            }
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            trading_selector.rebuild(win, &theme, &tr);
            black_box(trading_selector.mounted_modal());
        },
    );
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        trading_selector.unmount(win);
    }

    let pm_route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core");
    bench_shell.market.set_catalog(
        vec![
            ScopeDescriptor {
                route: pm_route.clone(),
                has_catalog: true,
                capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
            },
            ScopeDescriptor {
                route: hl_route.clone(),
                has_catalog: true,
                capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
            },
        ],
        Vec::new(),
    );
    bench_shell
        .market
        .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
    bench_shell
        .market
        .set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    {
        let mut guard = bench_shell.market.state.write();
        guard
            .prediction_pages
            .insert(VenueId::Polymarket, Ok(prediction_events_page(pm_route)));
        guard
            .prediction_pages
            .insert(VenueId::Hyperliquid, Ok(prediction_events_page(hl_route)));
    }

    let mut pred_selector = PredictionSelector::new(
        InstrumentPickerRequest {
            pane_id: PaneId::new_static("bench-pred"),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::PredictionEvents,
                kind_filter: InstrumentKindFilter::Kind(InstrumentKind::Outcome),
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        &bench_shell.services,
        Box::new(|_| {}),
    );
    while pred_selector.is_loading() {
        pred_selector.tick(&bench_shell.services, &tr, 0.016);
        std::thread::yield_now();
    }
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        pred_selector.rebuild(win, &theme, &bench_shell.services, &tr);
    }

    let mut toggle_pred = false;
    suite.measure_us(
        "kytrix_prediction_selector_split_sync_us",
        5,
        31,
        600.0,
        || {
            toggle_pred = !toggle_pred;
            let next_venue = if toggle_pred {
                VenueId::Hyperliquid
            } else {
                VenueId::Polymarket
            };
            pred_selector.select_venue(next_venue, &bench_shell.services);
            while pred_selector.is_loading() {
                pred_selector.tick(&bench_shell.services, &tr, 0.016);
                std::thread::yield_now();
            }
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            pred_selector.rebuild(win, &theme, &bench_shell.services, &tr);
            black_box(pred_selector.cards().len());
        },
    );
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        pred_selector.unmount(win);
    }

    bench_shell.shell.shutdown();
    drop(bench_shell);

    let mut shell_12 = BenchShell::new(make_12pane_workspace(), |market| {
        for v in VenueId::ALL {
            market.set_venue_state(v, VenueLoadState::Loaded);
        }
    });
    shell_12.pump_idle();

    suite.measure_batched_us(
        "kytrix_workspace_referenced_venues_scan_us",
        10,
        101,
        10.0,
        || {
            let mask = shell_12.shell.manager().active_referenced_venues();
            shell_12.shell.reconcile_workspace_venues();
            black_box(mask);
        },
    );
    shell_12.shell.shutdown();
    drop(shell_12);

    let hub_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("hub rt");
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
    let (bn_scopes, bn_listings) =
        build_2k_listings_for_venue(VenueId::Binance, BINANCE_SPOT, BINANCE_USD_M_PERP, 2_000);
    let (okx_scopes, okx_listings) =
        build_2k_listings_for_venue(VenueId::Okx, OKX_SPOT, OKX_SWAP, 200);
    let hub = MarketHub::new(
        hub_rt.handle().clone(),
        transport,
        venues_rx,
        secrets,
        vec![
            Arc::new(CatalogOnlyStubAdapter {
                id: VenueId::Binance,
                catalog: LoadedCatalog {
                    scopes: bn_scopes,
                    listings: bn_listings,
                },
            }),
            Arc::new(CatalogOnlyStubAdapter {
                id: VenueId::Okx,
                catalog: LoadedCatalog {
                    scopes: okx_scopes,
                    listings: okx_listings,
                },
            }),
        ],
        ReconnectPolicy::default(),
    );
    hub_rt.block_on(hub.load(VenueId::Okx)).expect("load okx");

    let disconnect_rounds = if cfg!(debug_assertions) { 3 } else { 15 };
    suite.measure_probe_us("kytrix_market_hub_disconnect_venue_us", 500.0, || {
        let mut samples = Vec::with_capacity(disconnect_rounds);
        for r in 0..disconnect_rounds {
            hub_rt
                .block_on(hub.load(VenueId::Binance))
                .expect("load binance");
            hub.ws_pool().upsert_external_metric(ws_metric(
                "binance:spot",
                "Binance",
                "spot",
                WsConnectionState::Connected,
                Some(22),
            ));
            hub.ws_pool().upsert_external_metric(ws_metric(
                "binance:usdm",
                "Binance",
                "usd-m",
                WsConnectionState::Connected,
                Some(31),
            ));
            let t0 = Instant::now();
            hub_rt.block_on(hub.disconnect(VenueId::Binance));
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            if r >= 2 || disconnect_rounds <= 3 {
                samples.push(elapsed_us);
            }
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    let mut filter = RttFilter::new();
    let rtt_base = Instant::now();
    suite.measure_batched_us(
        "transport_rtt_filter_1k_push_median_us",
        10,
        61,
        25.0,
        || {
            let mut sum = 0u64;
            for i in 0u32..1_000 {
                let now = rtt_base + Duration::from_millis(u64::from(i));
                let med = filter.push(15 + (i % 60), now);
                sum = sum.wrapping_add(u64::from(med));
            }
            black_box(sum);
        },
    );

    let mut non_pong_prober = WsRttProber::new(
        WsRttConfig::market_default(),
        0x1234_5678_9ABC_DEF0,
        rtt_base,
    );
    if let (WsRttAction::SendPing(tok), _) = non_pong_prober.poll_action(rtt_base) {
        non_pong_prober.mark_ping_sent(tok, rtt_base);
    }
    suite.measure_batched_us(
        "transport_ws_prober_10k_non_pong_frames_us",
        10,
        61,
        50.0,
        || {
            for _ in 0..10_000 {
                black_box(&mut non_pong_prober).on_non_pong_frame();
            }
            black_box(non_pong_prober.capability());
        },
    );

    let mut cycle_prober = WsRttProber::new(
        WsRttConfig::market_default(),
        0x0F1E_2D3C_4B5A_6978,
        rtt_base,
    );
    suite.measure_batched_us(
        "transport_ws_prober_1k_pong_cycle_us",
        10,
        61,
        150.0,
        || {
            cycle_prober.reset(rtt_base);
            let mut cycle_now = rtt_base;
            let mut changed_count = 0u32;
            for i in 0u32..1_000 {
                let (action, _) = cycle_prober.poll_action(cycle_now);
                if let WsRttAction::SendPing(token) = action {
                    cycle_prober.mark_ping_sent(token, cycle_now);
                    cycle_prober.on_non_pong_frame();
                    cycle_now += Duration::from_millis(12 + u64::from(i % 25));
                    let update = cycle_prober.on_pong(&token, cycle_now);
                    if update.changed {
                        changed_count += 1;
                    }
                }
                if let Some(next_at) = cycle_prober.next_deadline() {
                    cycle_now = next_at;
                }
            }
            black_box(changed_count);
        },
    );

    let router_routes: Vec<RouteKey> = (0..11)
        .map(|i| RouteKey::new(format_smolstr!("route:{i}")))
        .collect();
    let mut table_11 = ProxyTable::default().with_default(ProxyRule::System);
    for (idx, rk) in router_routes.iter().enumerate().take(10) {
        let rule = match idx % 4 {
            0 => ProxyRule::Direct,
            1 => ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: 18100 + idx as u16,
                auth: None,
            }),
            2 => ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: 18200 + idx as u16,
                auth: None,
                resolve_dns_at_remote: true,
            }),
            _ => ProxyRule::System,
        };
        table_11 = table_11.with_override(rk.clone(), rule);
    }
    let resolve_sys = Arc::new(BenchCountingSysProxy::new());
    let resolve_router = ProxyRouter::new(
        table_11.clone(),
        Arc::clone(&resolve_sys) as Arc<dyn SystemProxyProvider>,
    );
    let resolve_url = Url::parse("https://api.example.com/v1/ticker").expect("url");
    suite.measure_us(
        "transport_proxy_router_10k_resolve_us",
        5,
        31,
        600.0,
        || {
            let mut acc = 0u64;
            for i in 0..10_000usize {
                let rk = &router_routes[i % router_routes.len()];
                let res = resolve_router.resolve(rk, &resolve_url).expect("resolve");
                acc = acc.wrapping_add(res.route_generation);
            }
            black_box(acc);
        },
    );

    let fast_sys = Arc::new(BenchCountingSysProxy::new());
    let fast_router = ProxyRouter::new(
        table_11.clone(),
        Arc::clone(&fast_sys) as Arc<dyn SystemProxyProvider>,
    );
    let sys_route_key = router_routes[3].clone();
    let dir_route_key = router_routes[0].clone();
    let changed_key = RouteKey::new_static(ROUTE_BINANCE);
    let active_sys = fast_router
        .resolve(&sys_route_key, &resolve_url)
        .expect("active sys");
    let active_dir = fast_router
        .resolve(&dir_route_key, &resolve_url)
        .expect("active dir");
    let unrelated_outcome = fast_router.update_table(
        table_11
            .clone()
            .with_override(changed_key.clone(), ProxyRule::Direct),
    );
    assert!(unrelated_outcome.changed);
    let os_calls_before_fast = fast_sys.resolve_calls();
    suite.measure_us(
        "transport_proxy_router_10k_check_route_fast_path_us",
        5,
        31,
        300.0,
        || {
            for _ in 0..5_000 {
                let c1 = fast_router.check_route(&sys_route_key, &resolve_url, &active_sys);
                let c2 = fast_router.check_route(&dir_route_key, &resolve_url, &active_dir);
                assert_eq!(c1, RouteCheck::Unchanged);
                assert_eq!(c2, RouteCheck::Unchanged);
            }
        },
    );
    assert_eq!(fast_sys.resolve_calls(), os_calls_before_fast);

    let update_hub = TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        table_11.clone(),
        Arc::new(BenchCountingSysProxy::new()),
    );
    for rk in router_routes.iter().take(10) {
        let resolved = update_hub
            .router()
            .resolve(rk, &resolve_url)
            .expect("warm route");
        let _ = update_hub
            .http_pool()
            .client(rk, &resolved, HttpProfile::api())
            .expect("warm http");
        let _ = update_hub.ws_pool().client(rk, &resolved).expect("warm ws");
    }
    assert_eq!(update_hub.http_pool().len(), 10);
    assert_eq!(update_hub.ws_pool().len(), 10);
    let table_toggle_a = table_11.clone().with_override(
        changed_key.clone(),
        ProxyRule::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: 18080,
            auth: None,
        }),
    );
    let table_toggle_b = table_11.with_override(changed_key.clone(), ProxyRule::Direct);
    let mut toggle_update = false;
    suite.measure_us(
        "transport_proxy_router_1k_single_route_update_us",
        5,
        31,
        1500.0,
        || {
            for _ in 0..1_000 {
                toggle_update = !toggle_update;
                let next = if toggle_update {
                    table_toggle_a.clone()
                } else {
                    table_toggle_b.clone()
                };
                let out = update_hub.router().update_table(next);
                assert!(out.changed);
                update_hub.evict_stale();
            }
        },
    );
    assert_eq!(update_hub.http_pool().len(), 10);
    assert_eq!(update_hub.ws_pool().len(), 10);
    update_hub.lifecycle().cancel();

    let ws_bench_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("ws bench rt");
    let ws_srv_cancel = CancellationToken::new();
    let (ws_srv_addr, ws_srv_task) = ws_bench_rt.block_on(spawn_bench_ws_server(
        ws_bench_rt.handle().clone(),
        ws_srv_cancel.clone(),
    ));
    let ws_base_table = ProxyTable::default()
        .with_default(ProxyRule::Direct)
        .with_override(changed_key.clone(), ProxyRule::Direct);
    let ws_bench_transport = Arc::new(TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        ws_base_table.clone(),
        Arc::new(BenchCountingSysProxy::new()),
    ));
    let ws_pool = WsConnectionPool::new(
        ws_bench_rt.handle().clone(),
        Arc::clone(&ws_bench_transport),
        ReconnectPolicy::default(),
    );
    let ws_conn_cancel = CancellationToken::new();
    let ws_url_str = format_smolstr!("ws://{ws_srv_addr}/ws");
    let (okx_sess, hl_sess, pm_sess) = ws_bench_rt.block_on(async {
        let s1 = ws_pool
            .get_or_connect(
                WsConnKey {
                    venue: VenueId::Okx,
                    scope: SmolStr::new_static("spot"),
                    url: ws_url_str.clone(),
                },
                RouteKey::new_static("venue:okx"),
                HeaderMap::new(),
                None,
                &ws_conn_cancel,
            )
            .await
            .expect("okx bench ws");
        let s2 = ws_pool
            .get_or_connect(
                WsConnKey {
                    venue: VenueId::Hyperliquid,
                    scope: SmolStr::new_static("core-perp"),
                    url: ws_url_str.clone(),
                },
                RouteKey::new_static("venue:hyperliquid"),
                HeaderMap::new(),
                None,
                &ws_conn_cancel,
            )
            .await
            .expect("hl bench ws");
        let s3 = ws_pool
            .get_or_connect(
                WsConnKey {
                    venue: VenueId::Polymarket,
                    scope: SmolStr::new_static("predict"),
                    url: ws_url_str,
                },
                RouteKey::new_static("venue:polymarket"),
                HeaderMap::new(),
                None,
                &ws_conn_cancel,
            )
            .await
            .expect("pm bench ws");
        (s1, s2, s3)
    });
    let ws_table_a = ws_base_table.with_override(
        changed_key,
        ProxyRule::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: 18081,
            auth: None,
        }),
    );
    let ws_outcome = ws_bench_transport.router().update_table(ws_table_a);
    assert!(ws_outcome.changed);
    suite.measure_us(
        "market_runtime_ws_pool_1k_isolated_route_invalidate_us",
        5,
        31,
        1000.0,
        || {
            let mut closed_total = 0usize;
            for _ in 0..1_000 {
                let mask = ws_pool.invalidate_stale_routes(ws_bench_transport.router());
                if !mask.is_empty() {
                    closed_total += 1;
                }
            }
            assert_eq!(closed_total, 0);
            black_box(closed_total);
        },
    );
    assert!(!okx_sess.is_closed());
    assert!(!hl_sess.is_closed());
    assert!(!pm_sess.is_closed());
    ws_pool.close_all();
    ws_bench_transport.lifecycle().cancel();
    ws_srv_cancel.cancel();
    let _ = ws_bench_rt.block_on(ws_srv_task);
    drop(ws_pool);
    drop(ws_bench_transport);
    drop(ws_bench_rt);

    drop(hub);
    drop(hub_rt);

    let _ = Arc::new(Theme::dark());
    let _ = AtomicBool::new(false);
    let _ = Mutex::new(());
    suite.finish();
}
