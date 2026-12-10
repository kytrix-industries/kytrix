use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use config::{AppConfig, Appearance, ConfigHub, InMemorySecretStore, SecretStore};
use data_core::{
    BoxFuture, Decimal, DownloadFailure, DownloadId, DownloadManager, DownloadRequest,
    DownloadTask, ReleaseFetchError, ReleaseFetcher, ReleaseFormat, ReleaseManifest,
    ReleasePlatformAsset, UnixMillis, WsConnectionMetrics, WsConnectionState, parse_decimal,
};
use jiff::Timestamp;
use kytrix::{
    app::{ShellApp, ai_runtime::SwappableLocalTranslator, services::ShellServices},
    settings::search::SettingsPageId,
    updater::{
        UpdaterController, current_platform_key,
        install::{InstallError, InstallerBackend},
    },
};
use kytrix_model::{
    AccountIdentity, AuthSessionState, EntitlementFeature, EntitlementValue, KytrixAuthService,
    KytrixDataSource, MediaStore, NewsItem, NewsKind, PlanCode, SessionEntitlements, WalletKind,
    test_support::FakeKytrixHub,
};
use market_model::{
    BINANCE_SPOT, BINANCE_USD_M_PERP, Candle, CapabilityId, CapabilitySet, CatalogReader,
    HYPERLIQUID_CORE_PERP, HyperliquidWalletSource, InstrumentKind, InstrumentSelection,
    ListingInfo, ListingKey, ListingStatus, MarketDataSource, OKX_SWAP, OrderBookLevel,
    OrderBookSnapshot, POLYMARKET_PREDICT, PredictionCategory, PredictionEventCard,
    PredictionEventRef, PredictionEventsPage, PredictionOptionSummary, QuantityKind,
    ScopeDescriptor, VenueDirectory, VenueId, VenueLoadState, VenueRoute,
    test_support::FakeMarketHub,
};
use semver::Version;
use smol_str::{SmolStr, format_smolstr};
use tempfile::TempDir;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use ui_core::{
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    platform::Dispatcher,
};
use url::Url;
use widget::{
    descriptor::{InstrumentCapabilitySpec, InstrumentKindFilter},
    persistence::{
        FollowGroup, InstrumentTabSpec, PaneContentSpec, PaneId, PaneSpec, SplitOrientation,
        SplitRatio, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
    services::{InstrumentPickerPurpose, InstrumentPickerRequest},
};

struct ShowcaseFetcher(Option<ReleaseManifest>);

impl ReleaseFetcher for ShowcaseFetcher {
    fn fetch_latest<'a>(
        &'a self,
        _current_version: &'a Version,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<ReleaseManifest>, ReleaseFetchError>> {
        let out = self.0.clone();
        Box::pin(async move { Ok(out) })
    }
}

struct ShowcaseDownloads {
    tx: watch::Sender<Arc<[DownloadTask]>>,
}

impl ShowcaseDownloads {
    fn new() -> Self {
        let (tx, _) = watch::channel(Arc::from(Vec::<DownloadTask>::new()));
        Self { tx }
    }
}

impl DownloadManager for ShowcaseDownloads {
    fn enqueue(&self, _request: DownloadRequest) -> BoxFuture<'_, Result<(), DownloadFailure>> {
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

struct ShowcaseInstaller;

impl InstallerBackend for ShowcaseInstaller {
    fn is_supported(&self, _format: ReleaseFormat) -> bool {
        true
    }

    fn install(&self, _installer_path: &Path, _format: ReleaseFormat) -> Result<(), InstallError> {
        Ok(())
    }
}

fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("unix millis")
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
        .with(CapabilityId::ForceOrder)
        .with(CapabilityId::OpenInterest)
        .with(CapabilityId::TopTraderAccountRatio)
        .with(CapabilityId::TopTraderPositionRatio)
        .with(CapabilityId::LongShortAccountRatio)
        .with(CapabilityId::TakerVolume)
}

fn make_listing(route: &VenueRoute, symbol: &str, base: &str, kind: InstrumentKind) -> ListingInfo {
    let perp = kind == InstrumentKind::Perpetual;
    ListingInfo {
        key: ListingKey::new(route.clone(), symbol),
        kind,
        status: ListingStatus::Trading,
        base: SmolStr::new(base),
        quote: SmolStr::new_static("USDT"),
        display_name: if perp {
            format_smolstr!("{base}/USDT:USDT")
        } else {
            format_smolstr!("{base}/USDT")
        },
        native_symbol: SmolStr::new(symbol),
        price_tick: dec("0.10"),
        qty_step: dec("0.001"),
        contract_size: perp.then(|| dec("1")),
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: if perp { perp_caps() } else { spot_caps() },
    }
}

fn build_candles() -> Vec<Candle> {
    let mut out = Vec::with_capacity(88);
    let mut price = 94_800.0_f64;
    let start_ms = 1_783_900_000_000_i64;
    for i in 0..88_i64 {
        let wave = ((i as f64) * 0.23).sin() * 240.0 + ((i as f64) * 0.08).cos() * 160.0;
        let drift = if i < 28 {
            28.0
        } else if i < 54 {
            -16.0
        } else {
            46.0
        };
        let open = price;
        let close = (open + drift + wave * 0.36).max(91_500.0);
        let high = open.max(close) + 115.0 + ((i * 31) % 175) as f64;
        let low = open.min(close) - 105.0 - ((i * 23) % 160) as f64;
        let vol = 38.0 + ((i * 17) % 88) as f64 + (close - open).abs() * 0.15;
        price = close;
        let open_s = format!("{open:.1}");
        let high_s = format!("{high:.1}");
        let low_s = format!("{low:.1}");
        let close_s = format!("{close:.1}");
        let vol_s = format!("{vol:.3}");
        let qv_s = format!("{:.1}", vol * close);
        out.push(Candle {
            open_time: ts(start_ms + i * 3_600_000),
            open: dec(&open_s),
            high: dec(&high_s),
            low: dec(&low_s),
            close: dec(&close_s),
            volume: dec(&vol_s),
            quote_volume: dec(&qv_s),
            is_closed: i < 87,
        });
    }
    out
}

fn build_order_book(listing: &ListingKey) -> OrderBookSnapshot {
    let mid = 96_840.0_f64;
    let mut bids = Vec::with_capacity(18);
    let mut asks = Vec::with_capacity(18);
    for i in 0..18_i64 {
        let step = (i as f64 + 1.0) * 1.5;
        let bid_p = format!("{:.1}", mid - step);
        let ask_p = format!("{:.1}", mid + step);
        let bid_q = format!("{:.3}", 0.45 + ((i * 7) % 11) as f64 * 0.28);
        let ask_q = format!("{:.3}", 0.38 + ((i * 9) % 13) as f64 * 0.25);
        bids.push(OrderBookLevel {
            price: dec(&bid_p),
            quantity: dec(&bid_q),
        });
        asks.push(OrderBookLevel {
            price: dec(&ask_p),
            quantity: dec(&ask_q),
        });
    }
    OrderBookSnapshot {
        listing: listing.clone(),
        bids,
        asks,
        sequence: 1,
        timestamp: ts(1_784_125_800_000),
    }
}

fn build_prediction_page() -> PredictionEventsPage {
    let cat_macro = PredictionCategory {
        key: SmolStr::new_static("macro"),
        label: SmolStr::new_static("Macro"),
    };
    let cat_crypto = PredictionCategory {
        key: SmolStr::new_static("crypto"),
        label: SmolStr::new_static("Crypto"),
    };
    let cat_tech = PredictionCategory {
        key: SmolStr::new_static("tech"),
        label: SmolStr::new_static("AI & Tech"),
    };
    let cat_geo = PredictionCategory {
        key: SmolStr::new_static("geopolitics"),
        label: SmolStr::new_static("Geopolitics"),
    };

    let poly_route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let card = |id: &'static str,
                title: &'static str,
                cat: &PredictionCategory,
                opts: &[(&'static str, &'static str)],
                vol: &'static str,
                liq: &'static str| {
        PredictionEventCard {
            event: PredictionEventRef {
                route: poly_route.clone(),
                event_id: SmolStr::new_static(id),
            },
            title: SmolStr::new_static(title),
            category: cat.clone(),
            options: opts
                .iter()
                .map(|(l, p)| PredictionOptionSummary {
                    label: SmolStr::new_static(l),
                    probability: Some(dec(p)),
                })
                .collect(),
            volume: Some(dec(vol)),
            liquidity: Some(dec(liq)),
            end_time: Some(ts(1_795_000_000_000)),
        }
    };

    PredictionEventsPage {
        events: vec![
            card(
                "fed-cut-q3",
                "Federal Reserve rate cut at September FOMC meeting?",
                &cat_macro,
                &[
                    ("25 bps Cut", "0.62"),
                    ("Hold Steady", "0.31"),
                    ("50 bps Cut", "0.07"),
                ],
                "18450000",
                "2900000",
            ),
            card(
                "btc-120k-q4",
                "Bitcoin trades above $120,000 before December 31?",
                &cat_crypto,
                &[("Yes", "0.58"), ("No", "0.42")],
                "14200000",
                "1840000",
            ),
            card(
                "eth-etf-inflows",
                "Spot Ethereum ETF net weekly inflows exceed $1B?",
                &cat_crypto,
                &[("Yes", "0.44"), ("No", "0.56")],
                "6120000",
                "940000",
            ),
            card(
                "us-cpi-sub-25",
                "Next US Core CPI YoY prints below 2.5%?",
                &cat_macro,
                &[("Yes", "0.51"), ("No", "0.49")],
                "9340000",
                "1420000",
            ),
            card(
                "boj-hike-oct",
                "Bank of Japan raises policy rate in October?",
                &cat_macro,
                &[("Yes", "0.37"), ("No", "0.63")],
                "4880000",
                "710000",
            ),
            card(
                "nvda-4t-close",
                "NVIDIA market cap closes above $4.5T this quarter?",
                &cat_tech,
                &[("Yes", "0.49"), ("No", "0.51")],
                "7650000",
                "1180000",
            ),
            card(
                "sol-spot-etf",
                "US Spot Solana ETF begins trading before Q4?",
                &cat_crypto,
                &[("Yes", "0.73"), ("No", "0.27")],
                "11200000",
                "1650000",
            ),
            card(
                "hormuz-flow",
                "Strait of Hormuz daily tanker transit stays above 60?",
                &cat_geo,
                &[("Yes", "0.84"), ("No", "0.16")],
                "3290000",
                "620000",
            ),
        ],
        categories: vec![cat_macro, cat_crypto, cat_tech, cat_geo],
        next_cursor: Some(SmolStr::new_static("cursor-page-2")),
    }
}

fn build_workspace_doc(
    btc_perp: InstrumentSelection,
    eth_perp: InstrumentSelection,
) -> WorkspacesDocument {
    let candle_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::TabbedWidget {
            widget_id: SmolStr::new_static("kytrix.candlestick"),
            tabs: vec![
                InstrumentTabSpec::with_selection(btc_perp.clone(), true),
                InstrumentTabSpec::with_selection(eth_perp, true),
            ],
            active_tab: 0,
        },
        follow_group: Some(FollowGroup::GROUP_1),
    };
    let book_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::TabbedWidget {
            widget_id: SmolStr::new_static("kytrix.order_book"),
            tabs: vec![InstrumentTabSpec::with_selection(btc_perp, true)],
            active_tab: 0,
        },
        follow_group: Some(FollowGroup::GROUP_1),
    };
    let news_pane = PaneSpec::widget("kytrix.news", None);

    let layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::new(0.68).expect("ratio"),
        head: Box::new(WorkspaceLayout::Pane { pane: candle_pane }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::new(0.56).expect("ratio"),
            head: Box::new(WorkspaceLayout::Pane { pane: book_pane }),
            tail: Box::new(WorkspaceLayout::Pane { pane: news_pane }),
        }),
    };

    let ws1 = WorkspaceId::generate();
    let ws2 = WorkspaceId::generate();
    let ws3 = WorkspaceId::generate();
    WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1,
                name: SmolStr::new_static("BTC Perp Desk"),
                layout,
            },
            WorkspaceEntry {
                id: ws2,
                name: SmolStr::new_static("Macro & Equities"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec::empty(),
                },
            },
            WorkspaceEntry {
                id: ws3,
                name: SmolStr::new_static("Prediction Radar"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec::empty(),
                },
            },
        ],
    }
}

fn step_and_render(
    shell: &mut ShellApp,
    headless: &mut HeadlessApp,
    win_id: ui_core::tree::WindowId,
    dt_ms: f64,
) {
    {
        let (win, reactive) = headless
            .app
            .window_and_reactive_mut(win_id)
            .expect("window");
        shell.tick_frame(win, reactive, dt_ms / 1000.0);
    }
    headless.step_window(win_id, dt_ms).expect("step window");
}

fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&out_dir).expect("create out dir");

    let tmp = TempDir::new().expect("tempdir");
    let cfg_path = tmp.path().join("config.json");
    let ws_path = tmp.path().join("workspaces.json");

    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let hl_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let poly_predict = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);

    let btc_key = ListingKey::new(binance_perp.clone(), "BTCUSDT");
    let eth_key = ListingKey::new(binance_perp.clone(), "ETHUSDT");
    let ws_doc = build_workspace_doc(
        InstrumentSelection::new(btc_key.clone()),
        InstrumentSelection::new(eth_key.clone()),
    );
    std::fs::write(
        &ws_path,
        serde_json::to_string_pretty(&ws_doc).expect("serialize ws"),
    )
    .expect("write ws");

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio rt");
    let handle = rt.handle().clone();

    let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
    let (config_hub, config_recovery) =
        ConfigHub::open_at(cfg_path, Arc::clone(&secrets)).expect("config hub");
    let config = Arc::new(config_hub);

    let market = Arc::new(FakeMarketHub::new());
    let scopes = vec![
        ScopeDescriptor {
            route: binance_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: binance_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_swap.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: poly_predict,
            capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
            has_catalog: false,
        },
    ];
    let listings = vec![
        make_listing(&binance_perp, "BTCUSDT", "BTC", InstrumentKind::Perpetual),
        make_listing(&binance_perp, "ETHUSDT", "ETH", InstrumentKind::Perpetual),
        make_listing(&binance_perp, "SOLUSDT", "SOL", InstrumentKind::Perpetual),
        make_listing(&binance_perp, "BNBUSDT", "BNB", InstrumentKind::Perpetual),
        make_listing(&binance_perp, "XRPUSDT", "XRP", InstrumentKind::Perpetual),
        make_listing(&binance_perp, "DOGEUSDT", "DOGE", InstrumentKind::Perpetual),
        make_listing(&binance_perp, "HYPEUSDT", "HYPE", InstrumentKind::Perpetual),
        make_listing(&binance_spot, "BTCUSDT", "BTC", InstrumentKind::Spot),
        make_listing(&binance_spot, "ETHUSDT", "ETH", InstrumentKind::Spot),
        make_listing(&okx_swap, "BTC-USDT-SWAP", "BTC", InstrumentKind::Perpetual),
        make_listing(&hl_perp, "BTC", "BTC", InstrumentKind::Perpetual),
    ];
    market.set_catalog(scopes, listings);
    market.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    market.set_venue_state(VenueId::Okx, VenueLoadState::Loaded);
    market.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    market.set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
    {
        let mut st = market.state.write();
        st.candles.insert(btc_key.clone(), Ok(build_candles()));
        st.candles.insert(eth_key, Ok(build_candles()));
        st.order_books
            .insert(btc_key.clone(), Ok(build_order_book(&btc_key)));
        st.prediction_pages
            .insert(VenueId::Polymarket, Ok(build_prediction_page()));
    }

    let kytrix = Arc::new(FakeKytrixHub::new());
    kytrix.set_session(AuthSessionState::SignedIn(AccountIdentity {
        user_id: SmolStr::new_static("usr_obsidian_01"),
        wallet_kind: WalletKind::Ethereum,
        wallet_address: SmolStr::new_static("0x742d35Cc6634C0532925a3b844Bc454e4438f44e"),
        plan: PlanCode::Pro,
    }));
    let mut ent_values = BTreeMap::new();
    ent_values.insert(SmolStr::new_static("x"), EntitlementValue::Limit(100));
    ent_values.insert(
        SmolStr::new_static("wallet_tracker"),
        EntitlementValue::Limit(50),
    );
    ent_values.insert(
        SmolStr::new_static("news_realtime"),
        EntitlementValue::Enabled(true),
    );
    kytrix.set_entitlements(Some(SessionEntitlements {
        revision: 3,
        plan: PlanCode::Pro,
        values: ent_values,
        catalog: vec![
            EntitlementFeature {
                key: SmolStr::new_static("news_realtime"),
                display_name_en: SmolStr::new_static("Real-Time Wire Feed"),
                display_name_zh: SmolStr::new_static("实时新闻快讯流"),
                description: SmolStr::new_static("Sub-second institutional wire"),
                unit: SmolStr::new_static(""),
                min_value: 0,
                max_value: 1,
                sort_order: 1,
            },
            EntitlementFeature {
                key: SmolStr::new_static("x"),
                display_name_en: SmolStr::new_static("Tracked X Accounts"),
                display_name_zh: SmolStr::new_static("X 跟踪账号额度"),
                description: SmolStr::new_static("Live X stream profiles"),
                unit: SmolStr::new_static("profiles"),
                min_value: 0,
                max_value: 100,
                sort_order: 2,
            },
            EntitlementFeature {
                key: SmolStr::new_static("wallet_tracker"),
                display_name_en: SmolStr::new_static("On-Chain Wallets"),
                display_name_zh: SmolStr::new_static("链上钱包监控数"),
                description: SmolStr::new_static("ETH + SOL alert slots"),
                unit: SmolStr::new_static("wallets"),
                min_value: 0,
                max_value: 50,
                sort_order: 3,
            },
        ],
        next_change_at: None,
    }));

    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.1.0.exe").expect("url"),
            format: ReleaseFormat::Nsis,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(
        SmolStr::new_static("en"),
        "Obsidian Quartz terminal shell & low-latency telemetry.".to_owned(),
    );
    let manifest = ReleaseManifest {
        version: Version::new(0, 1, 0),
        notes,
        pub_date: Some(SmolStr::new_static("2026-07-15")),
        platforms,
    };

    let downloads: Arc<dyn DownloadManager> = Arc::new(ShowcaseDownloads::new());
    let fetcher: Arc<dyn ReleaseFetcher> = Arc::new(ShowcaseFetcher(Some(manifest)));
    let installer: Arc<dyn InstallerBackend> = Arc::new(ShowcaseInstaller);
    let updater = UpdaterController::new(
        handle.clone(),
        Version::new(0, 0, 3),
        fetcher,
        Arc::clone(&downloads),
        installer,
    );
    let ai_translator = SwappableLocalTranslator::new(handle.clone());

    let updated_at = ts(1_784_125_800_000);
    let (_market_ws_tx, market_ws_metrics) = watch::channel(Arc::from(vec![
        WsConnectionMetrics {
            id: SmolStr::new_static("binance:usdm"),
            label: SmolStr::new_static("Binance"),
            short_label: SmolStr::new_static("BIN"),
            scope: SmolStr::new_static("usd-m"),
            state: WsConnectionState::Connected,
            rtt_ms: Some(19),
            updated_at,
        },
        WsConnectionMetrics {
            id: SmolStr::new_static("okx:swap"),
            label: SmolStr::new_static("OKX"),
            short_label: SmolStr::new_static("OKX"),
            scope: SmolStr::new_static("swap"),
            state: WsConnectionState::Connected,
            rtt_ms: Some(46),
            updated_at,
        },
        WsConnectionMetrics {
            id: SmolStr::new_static("hl:perp"),
            label: SmolStr::new_static("Hyperliquid"),
            short_label: SmolStr::new_static("HL"),
            scope: SmolStr::new_static("perp"),
            state: WsConnectionState::Connected,
            rtt_ms: Some(84),
            updated_at,
        },
    ]));
    let (_kytrix_ws_tx, kytrix_ws_metrics) = watch::channel(Some(WsConnectionMetrics {
        id: SmolStr::new_static("kytrix:cloud"),
        label: SmolStr::new_static("Kytrix"),
        short_label: SmolStr::new_static("KX"),
        scope: SmolStr::new_static("cloud"),
        state: WsConnectionState::Connected,
        rtt_ms: Some(14),
        updated_at,
    }));

    let services = ShellServices {
        runtime: handle,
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

    let fixed_clock: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win_id = headless
        .create_window(
            "Kytrix",
            LogicalSize::new(px(1440.0), px(900.0)),
            ScaleFactor::ONE,
        )
        .expect("wgpu window");
    let dispatcher = Dispatcher::new();
    let mut shell = {
        let (win, reactive) = headless
            .app
            .window_and_reactive_mut(win_id)
            .expect("window + reactive");
        ShellApp::mount_with_clock(
            win,
            reactive,
            services,
            dispatcher,
            true,
            false,
            Arc::new(move || fixed_clock),
        )
    };

    shell.services().updater.check_now();

    for _ in 0..10 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
        std::thread::sleep(Duration::from_millis(20));
    }

    let news_items = [
        NewsItem {
            timestamp: ts(1_784_125_780_000),
            kind: NewsKind::General,
            title: Some(SmolStr::new_static(
                "BTC Perpetual OI surges to $28.4B as US cash open absorbs offers",
            )),
            content: SmolStr::new_static(
                "Funding rates remain constructive across Binance and OKX ahead of FOMC minutes.",
            ),
        },
        NewsItem {
            timestamp: ts(1_784_125_620_000),
            kind: NewsKind::General,
            title: Some(SmolStr::new_static(
                "ECB signals data-dependent path as European equities edge higher",
            )),
            content: SmolStr::new_static(
                "STOXX 600 financials and semiconductors lead afternoon session turnover.",
            ),
        },
        NewsItem {
            timestamp: ts(1_784_125_400_000),
            kind: NewsKind::General,
            title: Some(SmolStr::new_static(
                "Spot Bitcoin ETF net inflows top $610M in consecutive positive session",
            )),
            content: SmolStr::new_static(
                "Institutional desk volume concentrates in New York morning trading window.",
            ),
        },
    ];
    {
        let st = kytrix.state.read();
        for prod in &st.news_producers {
            for item in &news_items {
                let _ = prod.try_push(item.clone());
            }
        }
    }
    for _ in 0..8 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
        std::thread::sleep(Duration::from_millis(10));
    }

    headless
        .render_and_save_png(win_id, out_dir.join("kytrix_main_dark.png"))
        .expect("save kytrix_main_dark.png");

    let _ = shell.services().config.update(|cfg: &mut AppConfig| {
        cfg.appearance = Appearance::Light;
        Ok(())
    });
    {
        let (win, reactive) = headless
            .app
            .window_and_reactive_mut(win_id)
            .expect("window");
        shell.sync_theme_and_locale(win, reactive);
    }
    for _ in 0..6 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
    }
    headless
        .render_and_save_png(win_id, out_dir.join("kytrix_main_light.png"))
        .expect("save kytrix_main_light.png");

    let _ = shell.services().config.update(|cfg: &mut AppConfig| {
        cfg.appearance = Appearance::Dark;
        Ok(())
    });
    {
        let (win, reactive) = headless
            .app
            .window_and_reactive_mut(win_id)
            .expect("window");
        shell.sync_theme_and_locale(win, reactive);
    }
    for _ in 0..4 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
    }

    shell.peek_overlay_mut().open_immediate();
    for _ in 0..2 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
    }
    headless
        .render_and_save_png(win_id, out_dir.join("kytrix_peek_mid_dark.png"))
        .expect("save kytrix_peek_mid_dark.png");

    for _ in 0..18 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
    }
    headless
        .render_and_save_png(win_id, out_dir.join("kytrix_peek_open_dark.png"))
        .expect("save kytrix_peek_open_dark.png");

    shell.peek_overlay_mut().close_immediate();
    for _ in 0..16 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
    }

    shell.settings_modal_mut().open(SettingsPageId::Appearance);
    for _ in 0..6 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
    }
    headless
        .render_and_save_png(win_id, out_dir.join("kytrix_settings_dark.png"))
        .expect("save kytrix_settings_dark.png");

    let _ = shell.services().config.update(|cfg: &mut AppConfig| {
        cfg.appearance = Appearance::Light;
        Ok(())
    });
    {
        let (win, reactive) = headless
            .app
            .window_and_reactive_mut(win_id)
            .expect("window");
        shell.sync_theme_and_locale(win, reactive);
    }
    shell.settings_modal_mut().open(SettingsPageId::Account);
    for _ in 0..6 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
    }
    headless
        .render_and_save_png(win_id, out_dir.join("kytrix_settings_light.png"))
        .expect("save kytrix_settings_light.png");

    shell.settings_modal_mut().close();
    let _ = shell.services().config.update(|cfg: &mut AppConfig| {
        cfg.appearance = Appearance::Dark;
        Ok(())
    });
    {
        let (win, reactive) = headless
            .app
            .window_and_reactive_mut(win_id)
            .expect("window");
        shell.sync_theme_and_locale(win, reactive);
    }
    for _ in 0..4 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
    }

    let trading_handle = shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::Candlesticks,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: Some(InstrumentSelection::new(btc_key)),
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(|_| {}),
    );
    for _ in 0..6 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
    }
    headless
        .render_and_save_png(win_id, out_dir.join("kytrix_selector_trading_dark.png"))
        .expect("save kytrix_selector_trading_dark.png");
    drop(trading_handle);
    for _ in 0..3 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
    }

    let pred_handle = shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::PredictionEvents,
                kind_filter: InstrumentKindFilter::Kind(InstrumentKind::Outcome),
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(|_| {}),
    );
    for _ in 0..12 {
        step_and_render(&mut shell, &mut headless, win_id, 16.6);
        std::thread::sleep(Duration::from_millis(15));
    }
    headless
        .render_and_save_png(win_id, out_dir.join("kytrix_selector_prediction_dark.png"))
        .expect("save kytrix_selector_prediction_dark.png");
    drop(pred_handle);

    shell.shutdown();
    println!(
        "Rendered 8 Vulkan kytrix shell showcase PNGs into {}",
        out_dir.display()
    );
}
