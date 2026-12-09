use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use app_config::{
    settings::Config,
    widget::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion},
    workspace::{
        PaneContentSpec, PaneSpec, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
};
use app_config_provider::notification::ConfigNotification;
use i18n::language::codes::LanguageCode;
use market_participants_connector::{
    adapter::{
        request::ProtocolRequest,
        response::{NativeListing, NativeTicker, ProtocolResponse},
    },
    catalog::{
        batch::CatalogEntry, registry::asset::AssetTerms, store::Catalog, test_support as cat,
    },
    connector::{MarketParticipantsConnector, MarketParticipantsConnectorInput},
    error::MarketParticipantError,
    routing::PERPETUAL_SCOPE,
    runtime::MarketParticipantNetworkSnapshot,
    test_support::{FakeMarketAdapter, definitions},
};
use market_participants_model::{
    asset::{DerivativeUnderlying, UnderlyingRef},
    decimal::{Fraction, Price, Quantity, Ratio, Tick},
    identifier::{NativeSymbol, ReferenceSourceId, ReferenceTermsVersion, VenueId, VenueScopeId},
    instrument::{Instrument, InstrumentTerms, PerpetualTerms},
    listing::{
        continuity::{ListingContinuityKey, ListingContinuityTerms},
        identifiers::{BinanceListingIdentifiers, OkxListingIdentifiers, VenueListingIdentifiers},
        listing_impl::{ListingSnapshot, ListingStatus, VenueListing},
        route::{VenueListingKey, VenueRoute},
        rules::{
            CommonTradingRules, FundingInterval, FundingSchedule, LeverageTier, MarginMode,
            MarginProfile, PerpetualMarginTerms, PerpetualRisk, PerpetualTradingRules, PriceRule,
            ProductTradingRules, QuantityRule, TradingRules, VenueTradingPolicy,
        },
        venue::{BinanceProduct, OkxInstrumentType, PriceBasis},
    },
    market::units::QuantityUnit,
    reference::{
        PriceReferenceTerms, ReferenceAggregation, ReferenceObservation, ReferenceObservationKind,
        ReferenceSessionConvention, ReferenceSettlementConvention,
    },
    settlement::{ContractSize, ContractUnit, DerivativePnlModel},
};
use network::transport::hub::{TransportHub, TransportPolicy};
use parking_lot::Mutex;
use smol_str::SmolStr;
use ui_core::{
    event::InputKind,
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
};
use ui_kit::{kit::IconName, theme::Appearance};
use volume_heatmap::{
    DEFAULT_ATTEMPT_TIMEOUT, DEFAULT_REFRESH_INTERVAL, HeatmapTiming, MAX_TICKERS_PER_ROUTE,
    TILE_LIMIT, VolumeHeatmapConfig, VolumeHeatmapWidget,
};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y,
    },
};

type RouteTickersAnswer = Result<Vec<NativeListing<NativeTicker>>, MarketParticipantError>;

struct FakeHeatmapRig {
    connector: Arc<MarketParticipantsConnector>,
    binance_spot: VenueRoute,
    binance_perp: VenueRoute,
    okx_spot: VenueRoute,
    answers: Arc<Mutex<AHashMap<VenueRoute, RouteTickersAnswer>>>,
    fetch_counts: Arc<Mutex<AHashMap<VenueRoute, usize>>>,
    delay_ms: Arc<AtomicUsize>,
    block_binance: Arc<AtomicBool>,
    asset_terms: Mutex<Vec<AssetTerms>>,
}

struct UnblockGuard(Arc<AtomicBool>);

impl Drop for UnblockGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl FakeHeatmapRig {
    fn new(runtime: tokio::runtime::Handle) -> Self {
        let snapshot = Arc::new(MarketParticipantNetworkSnapshot::new(Config::default()));
        let notification = ConfigNotification::new(snapshot);
        let catalog = Arc::new(Catalog::new());

        let answers: Arc<Mutex<AHashMap<VenueRoute, RouteTickersAnswer>>> =
            Arc::new(Mutex::new(AHashMap::new()));
        let fetch_counts: Arc<Mutex<AHashMap<VenueRoute, usize>>> =
            Arc::new(Mutex::new(AHashMap::new()));
        let delay_ms = Arc::new(AtomicUsize::new(0));
        let block_binance = Arc::new(AtomicBool::new(false));

        let binance = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
        let okx = Arc::new(FakeMarketAdapter::new(VenueId::Okx));

        for adapter in [&binance, &okx] {
            let answers_map = Arc::clone(&answers);
            let counts_map = Arc::clone(&fetch_counts);
            let delay_ref = Arc::clone(&delay_ms);
            let block_ref = Arc::clone(&block_binance);
            adapter.on_execute(move |route, req| match req {
                ProtocolRequest::FetchAllTickers(_) => {
                    *counts_map.lock().entry(route.clone()).or_insert(0) += 1;
                    let sleep_ms = delay_ref.load(Ordering::Acquire);
                    if sleep_ms > 0 {
                        std::thread::sleep(Duration::from_millis(sleep_ms as u64));
                    }
                    if route.venue == VenueId::Binance {
                        let started = std::time::Instant::now();
                        while block_ref.load(Ordering::Acquire)
                            && started.elapsed() < Duration::from_secs(3)
                        {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                    }
                    let answer = answers_map
                        .lock()
                        .get(&route)
                        .cloned()
                        .unwrap_or_else(|| Ok(Vec::new()));
                    answer.map(ProtocolResponse::Tickers)
                }
                _ => Err(MarketParticipantError::Configuration(SmolStr::new_static(
                    "unexpected execute request",
                ))),
            });
        }

        let connector = Arc::new(
            MarketParticipantsConnector::new_with_fake_adapters(
                MarketParticipantsConnectorInput::new(
                    Arc::new(TransportHub::new(TransportPolicy::default())),
                    notification,
                )
                .with_runtime(runtime),
                catalog,
                vec![binance, okx],
            )
            .expect("build fake connector"),
        );

        let binance_spot = VenueRoute::new(
            VenueId::Binance,
            VenueScopeId::new("spot").expect("spot scope"),
        );
        let binance_perp = VenueRoute::new(
            VenueId::Binance,
            VenueScopeId::new(PERPETUAL_SCOPE).expect("perp scope"),
        );
        let okx_spot =
            VenueRoute::new(VenueId::Okx, VenueScopeId::new("spot").expect("spot scope"));

        let mut initial_terms: Vec<AssetTerms> = Vec::new();
        for code in cat::FIXTURE_CODES {
            initial_terms.push(AssetTerms::Currency(cat::currency_terms(code)));
        }
        for issuer in ["binance", "okx"] {
            for code in cat::FIXTURE_TOKENS {
                initial_terms.push(AssetTerms::CryptoToken(cat::token_terms(issuer, code)));
            }
        }

        Self {
            connector,
            binance_spot,
            binance_perp,
            okx_spot,
            answers,
            fetch_counts,
            delay_ms,
            block_binance,
            asset_terms: Mutex::new(initial_terms),
        }
    }

    fn register_tokens(&self, issuer: &str, codes: &[&str]) {
        let mut guard = self.asset_terms.lock();
        for code in codes {
            let term = AssetTerms::CryptoToken(cat::token_terms(issuer, code));
            let id = term.asset_id();
            if !guard.iter().any(|existing| existing.asset_id() == id) {
                guard.push(term);
            }
        }
    }

    fn install_registered_terms(&self) {
        let terms = self.asset_terms.lock().clone();
        cat::install_asset_terms(self.connector.catalog(), &terms);
    }

    fn load_binance(&self, spot_entries: Vec<CatalogEntry>, perp_entries: Vec<CatalogEntry>) {
        self.install_registered_terms();
        self.connector
            .load_fixture(
                &definitions(&[VenueId::Binance]),
                &[],
                &[
                    (self.binance_spot.clone(), spot_entries),
                    (self.binance_perp.clone(), perp_entries),
                ],
            )
            .expect("load binance fixture");
    }

    fn load_okx(&self, spot_entries: Vec<CatalogEntry>) {
        self.install_registered_terms();
        self.connector
            .load_fixture(
                &definitions(&[VenueId::Okx]),
                &[],
                &[(self.okx_spot.clone(), spot_entries)],
            )
            .expect("load okx fixture");
    }

    fn set_route_tickers(&self, route: VenueRoute, tickers: Vec<NativeListing<NativeTicker>>) {
        self.answers.lock().insert(route, Ok(tickers));
    }

    fn set_route_error(&self, route: VenueRoute, error: MarketParticipantError) {
        self.answers.lock().insert(route, Err(error));
    }

    fn fetch_count(&self, route: &VenueRoute) -> usize {
        self.fetch_counts.lock().get(route).copied().unwrap_or(0)
    }

    fn set_delay_ms(&self, ms: usize) {
        self.delay_ms.store(ms, Ordering::Release);
    }

    fn block_binance_guard(&self) -> UnblockGuard {
        self.block_binance.store(true, Ordering::Release);
        UnblockGuard(Arc::clone(&self.block_binance))
    }
}

fn binance_spot_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> CatalogEntry {
    cat::entry(route, cat::spot_token("binance", base, quote), symbol)
}

fn binance_currency_quote_entry(
    route: &VenueRoute,
    base: &str,
    quote_currency: &str,
    symbol: &str,
) -> CatalogEntry {
    cat::entry(
        route,
        cat::spot(cat::token("binance", base), cat::currency(quote_currency)),
        symbol,
    )
}

fn binance_perp_entry(route: &VenueRoute, base_code: &str, symbol: &str) -> CatalogEntry {
    let base = cat::token("binance", base_code);
    let quote = cat::token("binance", "USDT");
    let contract_size = ContractSize::new(
        ContractUnit::asset_quantity(Quantity::from(1_u8), quote.clone()).expect("contract unit"),
    )
    .expect("contract size");
    let reference = PriceReferenceTerms {
        underlying: UnderlyingRef::Asset(base.clone()),
        quote_asset: quote.clone(),
        basis: PriceBasis::PerAssetUnit,
        observation: ReferenceObservation {
            source: ReferenceSourceId::new("binance").expect("source"),
            kind: ReferenceObservationKind::Mark,
        },
        aggregation: ReferenceAggregation::Direct,
        session: ReferenceSessionConvention::Continuous,
        settlement: ReferenceSettlementConvention::Continuous,
        schema_version: ReferenceTermsVersion::new("v1").expect("version"),
    }
    .reference_id()
    .expect("reference id");
    let instrument = Instrument::new(InstrumentTerms::Perpetual(
        PerpetualTerms::new(
            DerivativeUnderlying::new(UnderlyingRef::Asset(base.clone()), reference),
            quote.clone(),
            quote.clone(),
            contract_size,
            DerivativePnlModel::Linear,
            None,
        )
        .expect("perp terms"),
    ))
    .expect("perp instrument");
    let key = cat::continuity_key(route, symbol, BinanceProduct::Perpetual);
    let listing = VenueListing::new(
        key.clone(),
        *instrument.id(),
        Some(NativeSymbol::new(symbol).expect("symbol")),
        Vec::new(),
        VenueListingIdentifiers::Binance(BinanceListingIdentifiers {
            product: BinanceProduct::Perpetual,
            future_series: None,
            option_series: None,
        }),
    )
    .expect("perp listing");
    let initial = Fraction::new("0.1".parse::<Ratio>().expect("ratio")).expect("fraction");
    let maintenance = Fraction::new("0.05".parse::<Ratio>().expect("ratio")).expect("fraction");
    let tick = Tick::try_from("0.01".parse::<Quantity>().expect("tick qty")).expect("tick");
    let rules = TradingRules {
        common: CommonTradingRules {
            price: PriceRule {
                quote_asset: quote.clone(),
                basis: PriceBasis::PerAssetUnit,
                tick,
                minimum: None,
                maximum: None,
            },
            quantity: QuantityRule {
                unit: QuantityUnit::AssetUnits { asset: base },
                step: "0.001".parse::<Quantity>().expect("step"),
                minimum: None,
                maximum: None,
            },
            notional: None,
            venue_policy: Arc::new(VenueTradingPolicy::continuous()),
        },
        product: Arc::new(ProductTradingRules::Perpetual(PerpetualTradingRules {
            risk: PerpetualRisk::Published(
                PerpetualMarginTerms::new(
                    MarginProfile::new(MarginMode::Cross, initial, maintenance, quote.clone())
                        .expect("margin profile"),
                    vec![
                        LeverageTier::new(Quantity::from(1_000_u64), 10, maintenance)
                            .expect("tier"),
                    ],
                )
                .expect("margin terms"),
            ),
            funding: FundingSchedule::new(FundingInterval::Adaptive, None, None, quote)
                .expect("funding"),
            open_interest_cap: None,
        })),
    };
    let snapshot = ListingSnapshot::new(key, rules, ListingStatus::Trading, None, None, 0)
        .expect("perp snapshot");
    CatalogEntry {
        instrument,
        listing,
        snapshot,
    }
}

fn okx_spot_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> CatalogEntry {
    let instrument = cat::spot_token("okx", base, quote);
    let key = ListingContinuityKey {
        route: route.clone(),
        terms: ListingContinuityTerms::Okx {
            instrument_id: NativeSymbol::new(symbol).expect("okx symbol"),
            instrument_type: OkxInstrumentType::Spot,
        },
    }
    .listing_key()
    .expect("okx listing key");
    let listing = VenueListing::new(
        key.clone(),
        *instrument.id(),
        Some(NativeSymbol::new(symbol).expect("okx symbol")),
        Vec::new(),
        VenueListingIdentifiers::Okx(OkxListingIdentifiers {
            instrument_type: OkxInstrumentType::Spot,
            instrument_family: None,
            future_series: None,
            option_series: None,
        }),
    )
    .expect("okx spot listing");
    let (quote_asset, base_asset) = cat::spot_assets(&instrument);
    let snapshot = ListingSnapshot::new(
        key,
        cat::rules(quote_asset, base_asset),
        ListingStatus::Trading,
        None,
        None,
        0,
    )
    .expect("okx spot snapshot");
    CatalogEntry {
        instrument,
        listing,
        snapshot,
    }
}

fn native_ticker(
    key: VenueListingKey,
    open: &str,
    close: &str,
    notional: &str,
) -> NativeListing<NativeTicker> {
    NativeListing::new(
        key,
        NativeTicker {
            monotonic_id: Some(1),
            open: open.parse::<Price>().expect("open"),
            high: None,
            low: None,
            close: close.parse::<Price>().expect("close"),
            traded_quantity: None,
            traded_notional: Some(notional.parse::<Quantity>().expect("notional")),
        },
    )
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
                    Some(
                        app_config::widget::decode_or_default::<VolumeHeatmapConfig>(
                            config.clone(),
                        ),
                    )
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

fn treemap_tile_nodes(harness: &WidgetTestHarness) -> Vec<ui_core::headless::DomDumpNode> {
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

#[test]
fn config_roundtrip_and_descriptor_metadata() {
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
    assert_eq!(DEFAULT_REFRESH_INTERVAL, Duration::from_secs(600));
    assert_eq!(DEFAULT_ATTEMPT_TIMEOUT, Duration::from_secs(15));
    assert_eq!(TILE_LIMIT, 20);
    assert_eq!(MAX_TICKERS_PER_ROUTE, 10_000);

    let empty: VolumeHeatmapConfig = serde_json::from_str("{}").expect("empty config");
    assert_eq!(empty.venue, None);

    let with_extra: VolumeHeatmapConfig =
        serde_json::from_str(r#"{"venue":"binance","futureField":42}"#).expect("ignore unknown");
    assert_eq!(with_extra.venue, Some(VenueId::Binance));

    let cfg = VolumeHeatmapConfig {
        venue: Some(VenueId::Okx),
    };
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode config");
    assert_eq!(encoded.decode::<VolumeHeatmapConfig>(), cfg);
}

#[test]
fn waiting_state_to_loaded_spot_filtering_stablecoin_exclusion_and_top_20_ranking() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new(rt.clone()));
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    assert_contains_text(harness.window(), "This market has not been loaded yet");
    assert_contains_text(harness.window(), "Binance");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);

    let rig = rig_slot.lock().clone().expect("rig");
    let coin_codes: Vec<String> = (0..22usize).map(|i| format!("C{i:02}")).collect();
    let coin_code_refs: Vec<&str> = coin_codes.iter().map(String::as_str).collect();
    rig.register_tokens("binance", &coin_code_refs);
    rig.register_tokens(
        "binance",
        &[
            "U", "USDC", "USD1", "USD", "FDUSD", "USDS", "NOQ1", "USDT0", "NOQ2", "NOQ3",
            "PERPONLY",
        ],
    );
    let mut spot_entries = Vec::new();
    let mut spot_tickers = Vec::new();

    for i in 0..22usize {
        let base = format!("C{i:02}");
        let quote = if i % 3 == 0 { "USDC" } else { "USDT" };
        let symbol = format!("{base}{quote}");
        let entry = binance_spot_entry(&rig.binance_spot, &base, quote, &symbol);
        let key = entry.listing.key.clone();
        let (open, close) = match i % 3 {
            0 => ("100", "112"),
            1 => ("100", "91"),
            _ => ("100", "100"),
        };
        let notional = format!("{}", (25 - i) * 10_000_000);
        spot_entries.push(entry);
        spot_tickers.push(native_ticker(key, open, close, &notional));
    }

    for excluded in ["U", "USDC", "USD1", "USD", "FDUSD", "USDS"] {
        let symbol = format!("{excluded}USDT");
        let entry = binance_spot_entry(&rig.binance_spot, excluded, "USDT", &symbol);
        let key = entry.listing.key.clone();
        spot_entries.push(entry);
        spot_tickers.push(native_ticker(key, "1", "1", "999000000000"));
    }

    let non_exact_quote = binance_spot_entry(&rig.binance_spot, "NOQ1", "USDT0", "NOQ1USDT0");
    spot_tickers.push(native_ticker(
        non_exact_quote.listing.key.clone(),
        "10",
        "12",
        "888000000000",
    ));
    spot_entries.push(non_exact_quote);

    let btc_quote = binance_spot_entry(&rig.binance_spot, "NOQ2", "BTC", "NOQ2BTC");
    spot_tickers.push(native_ticker(
        btc_quote.listing.key.clone(),
        "10",
        "12",
        "777000000000",
    ));
    spot_entries.push(btc_quote);

    let fiat_quote = binance_currency_quote_entry(&rig.binance_spot, "NOQ3", "USD", "NOQ3USD");
    spot_tickers.push(native_ticker(
        fiat_quote.listing.key.clone(),
        "10",
        "12",
        "666000000000",
    ));
    spot_entries.push(fiat_quote);

    let perp_entry = binance_perp_entry(&rig.binance_perp, "PERPONLY", "PERPONLYUSDT");
    let perp_ticker = native_ticker(perp_entry.listing.key.clone(), "50", "55", "950000000000");

    rig.set_route_tickers(rig.binance_spot.clone(), spot_tickers);
    rig.set_route_tickers(rig.binance_perp.clone(), vec![perp_ticker]);
    rig.load_binance(spot_entries, vec![perp_entry]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "C00")
    });

    let tiles = treemap_tile_nodes(&harness);
    assert_eq!(tiles.len(), TILE_LIMIT, "treemap must cap at top 20 tiles");

    let labels: Vec<String> = tiles.iter().filter_map(|n| n.a11y_label.clone()).collect();
    assert!(labels.iter().any(|l| l.starts_with("C00/USDC ")));
    assert!(labels.iter().any(|l| l.starts_with("C01/USDT ")));
    assert!(labels.iter().any(|l| l.starts_with("C19/USDT ")));
    assert!(!labels.iter().any(|l| l.starts_with("C20/")));
    assert!(!labels.iter().any(|l| l.starts_with("C21/")));

    for forbidden in [
        "U/",
        "USDC/",
        "USD1/",
        "USD/",
        "FDUSD/",
        "USDS/",
        "NOQ1/",
        "NOQ2/",
        "NOQ3/",
        "PERPONLY/",
    ] {
        assert!(
            !labels.iter().any(|l| l.starts_with(forbidden)),
            "excluded asset prefix {forbidden} leaked into treemap tiles: {labels:?}"
        );
    }

    let saved = decode_saved_heatmap_config(&harness);
    assert_eq!(saved.venue, Some(VenueId::Binance));

    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Button,
        "Refresh the volume heat map now",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "m");

    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn venue_switcher_dropdown_manual_refresh_and_error_retry_recovery() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new(rt.clone()));
            rig.register_tokens("okx", &["SOL", "AVAX", "DOGE", "LINK", "USDT", "USDC"]);
            let btc = binance_spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let eth = binance_spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![
                    native_ticker(btc.listing.key.clone(), "60000", "64000", "150000000"),
                    native_ticker(eth.listing.key.clone(), "3000", "2900", "80000000"),
                ],
            );
            rig.load_binance(vec![btc, eth], Vec::new());

            let sol = okx_spot_entry(&rig.okx_spot, "SOL", "USDT", "SOL-USDT");
            let avax = okx_spot_entry(&rig.okx_spot, "AVAX", "USDC", "AVAX-USDC");
            let doge = okx_spot_entry(&rig.okx_spot, "DOGE", "USDT", "DOGE-USDT");
            let link = okx_spot_entry(&rig.okx_spot, "LINK", "USDT", "LINK-USDT");
            rig.set_route_tickers(
                rig.okx_spot.clone(),
                vec![
                    native_ticker(sol.listing.key.clone(), "140", "154", "95000000"),
                    native_ticker(avax.listing.key.clone(), "35", "32", "45000000"),
                ],
            );
            rig.load_okx(vec![sol, avax, doge, link]);

            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert_contains_text(harness.window(), "ETH");
    assert_not_contains_text(harness.window(), "SOL");

    harness.click_a11y(accesskit::Role::ComboBox, "Binance");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBoxOption, "OKX");

    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    let saved = decode_saved_heatmap_config(&harness);
    assert_eq!(saved.venue, Some(VenueId::Okx));

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "SOL")
    });
    assert_contains_text(harness.window(), "AVAX");
    assert_not_contains_text(harness.window(), "BTC");
    assert_no_visible_text_overlap(harness.window());

    let rig = rig_slot.lock().clone().expect("rig");
    let okx_sol_key = ListingContinuityKey {
        route: rig.okx_spot.clone(),
        terms: ListingContinuityTerms::Okx {
            instrument_id: NativeSymbol::new("SOL-USDT").expect("sym"),
            instrument_type: OkxInstrumentType::Spot,
        },
    }
    .listing_key()
    .expect("sol key");
    let okx_doge_key = ListingContinuityKey {
        route: rig.okx_spot.clone(),
        terms: ListingContinuityTerms::Okx {
            instrument_id: NativeSymbol::new("DOGE-USDT").expect("sym"),
            instrument_type: OkxInstrumentType::Spot,
        },
    }
    .listing_key()
    .expect("doge key");
    let okx_link_key = ListingContinuityKey {
        route: rig.okx_spot.clone(),
        terms: ListingContinuityTerms::Okx {
            instrument_id: NativeSymbol::new("LINK-USDT").expect("sym"),
            instrument_type: OkxInstrumentType::Spot,
        },
    }
    .listing_key()
    .expect("link key");

    let count_before_refresh = rig.fetch_count(&rig.okx_spot);
    rig.set_route_tickers(
        rig.okx_spot.clone(),
        vec![
            native_ticker(okx_sol_key.clone(), "140", "160", "110000000"),
            native_ticker(okx_doge_key, "0.15", "0.18", "75000000"),
        ],
    );
    harness.click_a11y(accesskit::Role::Button, "Refresh the volume heat map now");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "DOGE")
    });
    assert!(rig.fetch_count(&rig.okx_spot) > count_before_refresh);

    rig.set_route_error(rig.okx_spot.clone(), MarketParticipantError::ServiceClosed);
    harness.click_a11y(accesskit::Role::Button, "Refresh the volume heat map now");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(harness.window(), "SOL");
    assert_has_a11y_role(harness.window(), accesskit::Role::Alert, "");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    rig.set_route_tickers(
        rig.okx_spot.clone(),
        vec![
            native_ticker(okx_sol_key, "140", "165", "120000000"),
            native_ticker(okx_link_key, "14", "17", "90000000"),
        ],
    );
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "LINK")
    });
    assert_not_contains_text(harness.window(), "Retry");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn initial_load_timeout_error_and_retry_recovery() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig {
            venue: Some(VenueId::Binance),
        },
        move |rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new(rt.clone()));
            let btc = binance_spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![native_ticker(
                    btc.listing.key.clone(),
                    "60000",
                    "63000",
                    "90000000",
                )],
            );
            rig.set_delay_ms(220);
            rig.load_binance(vec![btc], Vec::new());
            services.insert(Arc::clone(&rig.connector));
            services.insert(Arc::new(HeatmapTiming {
                refresh_interval: Duration::from_secs(600),
                attempt_timeout: Duration::from_millis(60),
            }));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("did not answer"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    let rig = rig_slot.lock().clone().expect("rig");
    rig.set_delay_ms(0);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert_not_contains_text(harness.window(), "did not answer");
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn hover_tooltip_shows_all_metrics_changes_pixels_and_hides_on_leave() {
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new(rt.clone()));
            let btc = binance_spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let eth = binance_spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
            let sol = binance_spot_entry(&rig.binance_spot, "SOL", "USDC", "SOLUSDC");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![
                    native_ticker(btc.listing.key.clone(), "60000", "65000", "81250000"),
                    native_ticker(eth.listing.key.clone(), "3000", "2850", "40000000"),
                    native_ticker(sol.listing.key.clone(), "150", "150", "20000000"),
                ],
            );
            rig.load_binance(vec![btc, eth, sol], Vec::new());
            services.insert(Arc::clone(&rig.connector));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert!(harness.pump_until_idle(120).idle);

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

    let before_hover = harness.readback();
    assert_region_non_uniform(&before_hover, body_rect);

    let btc_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC/USDT"))
        })
        .expect("btc tile");
    harness.hover(
        btc_tile.x + btc_tile.width * 0.5,
        btc_tile.y + btc_tile.height * 0.5,
    );
    harness.pump_frames(2, 16.6);

    assert_has_a11y_role(harness.window(), accesskit::Role::Tooltip, "BTC/USDT");
    assert_contains_text(harness.window(), "BTC/USDT");
    assert_contains_text(harness.window(), "Price");
    assert_contains_text(harness.window(), "65,000");
    assert_contains_text(harness.window(), "24h Change %");
    assert_contains_text(harness.window(), "+8.33%");
    assert_contains_text(harness.window(), "Volume");
    assert_contains_text(harness.window(), "81.3M USDT");
    assert_no_visible_text_overlap(harness.window());

    let during_hover = harness.readback();
    assert_region_changed(&before_hover, &during_hover, body_rect, 0.005);

    let eth_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("ETH/USDT"))
        })
        .expect("eth tile");
    harness.hover(
        eth_tile.x + eth_tile.width * 0.5,
        eth_tile.y + eth_tile.height * 0.5,
    );
    harness.pump_frames(2, 16.6);

    assert_has_a11y_role(harness.window(), accesskit::Role::Tooltip, "ETH/USDT");
    assert_contains_text(harness.window(), "ETH/USDT");
    assert_contains_text(harness.window(), "2,850");
    assert_contains_text(harness.window(), "-5.00%");
    assert_contains_text(harness.window(), "40M USDT");
    assert_no_visible_text_overlap(harness.window());

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frames(3, 16.6);

    assert_not_contains_text(harness.window(), "24h Change %");
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Tooltip, "").is_none(),
        "tooltip must disappear after PointerLeave"
    );
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn visual_gates_market_color_scheme_locale_resize_and_warm_cache_restore() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<VolumeHeatmapWidget>()
        .expect("register volume_heatmap");

    let pane_id = PaneId::generate();
    let encoded = VersionedWidgetConfig::encode(&VolumeHeatmapConfig::default()).expect("encode");
    let ws1_id = WorkspaceId::generate();
    let ws2_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1_id.clone(),
                name: SmolStr::new_static("Heatmap"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_id,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.volume_heatmap"),
                            config: Some(encoded),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws2_id.clone(),
                name: SmolStr::new_static("Other"),
                layout: WorkspaceLayout::single_empty_pane(),
            },
        ],
    };

    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new(rt.clone()));
            rig.register_tokens("binance", &["BNB", "XRP", "ADA", "AVAX", "DOT"]);
            let coins = [
                ("BTC", "USDT", "60000", "66000", "200000000"),
                ("ETH", "USDT", "3000", "2700", "140000000"),
                ("SOL", "USDC", "140", "158", "90000000"),
                ("BNB", "USDT", "600", "580", "65000000"),
                ("XRP", "USDT", "0.50", "0.50", "50000000"),
                ("ADA", "USDT", "0.45", "0.49", "35000000"),
                ("AVAX", "USDC", "34", "31", "28000000"),
                ("DOT", "USDT", "7.00", "7.42", "22000000"),
            ];
            let mut entries = Vec::new();
            let mut tickers = Vec::new();
            for (base, quote, open, close, notional) in coins {
                let sym = format!("{base}{quote}");
                let entry = binance_spot_entry(&rig.binance_spot, base, quote, &sym);
                tickers.push(native_ticker(
                    entry.listing.key.clone(),
                    open,
                    close,
                    notional,
                ));
                entries.push(entry);
            }
            rig.set_route_tickers(rig.binance_spot.clone(), tickers);
            rig.load_binance(entries, Vec::new());
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert!(harness.pump_until_idle(120).idle);

    let treemap_group = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap")
        .expect("treemap group");
    let body_rect = LogicalRect::new(
        px(treemap_group.x),
        px(treemap_group.y),
        px(treemap_group.width),
        px(treemap_group.height),
    );
    let intl_img = harness.readback();
    assert_region_non_uniform(&intl_img, body_rect);

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness.host.theme.toggle_market_scheme(reactive);
        harness
            .manager
            .refresh_theme_or_locale(window, reactive, &harness.host);
    }
    harness.pump_frames(2, 16.6);
    let asia_img = harness.readback();
    assert_region_changed(&intl_img, &asia_img, body_rect, 0.20);

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness.host.theme.toggle_market_scheme(reactive);
        harness
            .manager
            .refresh_theme_or_locale(window, reactive, &harness.host);
    }
    harness.pump_frames(2, 16.6);

    harness.set_language(LanguageCode::ZhCn);
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "币安");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(LanguageCode::En);

    harness.set_appearance(Appearance::Light);
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());
    harness.set_appearance(Appearance::Dark);

    harness.set_time_zone(time::UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());
    harness.set_time_zone(time::UtcOffset::UTC);

    harness.run_standard_ui_gates();

    let wide_tiles = treemap_tile_nodes(&harness);
    let wide_btc_w = wide_tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC/USDT"))
        })
        .expect("wide btc")
        .width;

    harness.resize(420.0, 340.0);
    harness.pump_frames(2, 16.6);
    let narrow_pane = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    let narrow_tiles = treemap_tile_nodes(&harness);
    assert_eq!(narrow_tiles.len(), 8);
    for tile in &narrow_tiles {
        assert_non_zero_area(harness.window(), tile.id);
        assert_contained_within(harness.window(), tile.id, narrow_pane, 2.0);
    }
    let narrow_btc_w = narrow_tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC/USDT"))
        })
        .expect("narrow btc")
        .width;
    assert!(narrow_btc_w < wide_btc_w);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());

    harness.resize(1280.0, 800.0);
    harness.pump_frames(2, 16.6);
    let restored_wide_w = treemap_tile_nodes(&harness)
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC/USDT"))
        })
        .expect("restored wide btc")
        .width;
    assert!(restored_wide_w > narrow_btc_w);

    let rig = rig_slot.lock().clone().expect("rig");
    {
        let (window, reactive) = harness
            .headless
            .app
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
    harness.pump_frame(16.6);

    assert_contains_text(harness.window(), "BTC");
    assert_contains_text(harness.window(), "ETH");
    assert_contains_text(harness.window(), "SOL");
    assert_not_contains_text(harness.window(), "Connecting");
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());

    drop(_unblock);
    harness.pump_frames(4, 16.6);
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn empty_qualifying_tickers_renders_no_data_state_and_settles_idle() {
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new(rt.clone()));
            let usdc = binance_spot_entry(&rig.binance_spot, "USDC", "USDT", "USDCUSDT");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![native_ticker(
                    usdc.listing.key.clone(),
                    "1",
                    "1",
                    "50000000",
                )],
            );
            rig.load_binance(vec![usdc], Vec::new());
            services.insert(Arc::clone(&rig.connector));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn route_ticker_cap_and_automatic_poll_refresh() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<VolumeHeatmapWidget>(
        VolumeHeatmapConfig::default(),
        move |rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new(rt.clone()));
            let btc = binance_spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let eth = binance_spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
            let over_cap: Vec<NativeListing<NativeTicker>> = (0..=MAX_TICKERS_PER_ROUTE)
                .map(|i| {
                    let mut item = native_ticker(btc.listing.key.clone(), "100", "110", "50000");
                    item.data.monotonic_id = Some(i as i64);
                    item
                })
                .collect();
            rig.set_route_tickers(rig.binance_spot.clone(), over_cap);
            rig.load_binance(vec![btc, eth], Vec::new());
            services.insert(Arc::clone(&rig.connector));
            services.insert(Arc::new(HeatmapTiming {
                refresh_interval: Duration::from_millis(90),
                attempt_timeout: Duration::from_secs(5),
            }));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("10001"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let rig = rig_slot.lock().clone().expect("rig");
    let btc_key = cat::listing_key(&rig.binance_spot, "BTCUSDT");
    let eth_key = cat::listing_key(&rig.binance_spot, "ETHUSDT");
    rig.set_route_tickers(
        rig.binance_spot.clone(),
        vec![native_ticker(btc_key.clone(), "60000", "64000", "95000000")],
    );
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });

    rig.set_route_tickers(
        rig.binance_spot.clone(),
        vec![
            native_ticker(btc_key, "60000", "64000", "95000000"),
            native_ticker(eth_key, "3000", "3200", "70000000"),
        ],
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "ETH")
    });
    assert_no_visible_text_overlap(harness.window());
}
