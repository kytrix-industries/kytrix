use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use app_config::{
    widget::VersionedWidgetConfig,
    workspace::{
        FollowGroup, InstrumentTabSpec, PaneContentSpec, PaneSpec, SplitOrientation,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
};
use app_config_provider::notification::ConfigNotification;
use candlestick::{
    CandlestickIndicatorConfig, CandlestickTabConfig, CandlestickWidget, IndicatorLineConfig,
    PERIOD_MAX, PERIOD_MIN, view::CandlestickConfig,
};
use i18n::language::codes::LanguageCode;
use market_participants_connector::{
    adapter::{
        request::ProtocolRequest,
        response::{NativeCandlestick, NativeListing, ProtocolEvent, ProtocolResponse},
        r#trait::AdapterLimits,
    },
    catalog::{batch::CatalogEntry, store::Catalog, test_support as cat},
    connector::{MarketParticipantsConnector, MarketParticipantsConnectorInput},
    error::MarketParticipantError,
    market::timeframe::{Adjustment, TimeFrame},
    routing::PERPETUAL_SCOPE,
    runtime::MarketParticipantNetworkSnapshot,
    test_support::{FakeMarketAdapter, definitions, subscription_channel},
};
use market_participants_model::{
    asset::{DerivativeUnderlying, UnderlyingRef},
    decimal::{Fraction, Price, Quantity, Ratio, Tick},
    identifier::{NativeSymbol, ReferenceSourceId, ReferenceTermsVersion, VenueId},
    instrument::{Instrument, InstrumentTerms, PerpetualTerms},
    listing::{
        identifiers::{BinanceListingIdentifiers, VenueListingIdentifiers},
        listing_impl::{ListingSnapshot, ListingStatus, VenueListing},
        route::{VenueListingKey, VenueRoute},
        rules::{
            CommonTradingRules, FundingInterval, FundingSchedule, LeverageTier, MarginMode,
            MarginProfile, PerpetualMarginTerms, PerpetualRisk, PerpetualTradingRules, PriceRule,
            ProductTradingRules, QuantityRule, TradingRules, VenueTradingPolicy,
        },
        venue::{BinanceProduct, PriceBasis},
    },
    market::{selection::InstrumentSelection, units::QuantityUnit},
    reference::{
        PriceReferenceTerms, ReferenceAggregation, ReferenceObservation, ReferenceObservationKind,
        ReferenceSessionConvention, ReferenceSettlementConvention,
    },
    settlement::{ContractSize, ContractUnit, DerivativePnlModel},
};
use network::transport::hub::{TransportHub, TransportPolicy};
use smol_str::SmolStr;
use time::UtcOffset;
use ui_core::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
};
use widget::{
    identity::{PaneId, TabId},
    pane::SplitPlacement,
    prelude::*,
    test_support::{
        WidgetTestHarness,
        assertions::{
            assert_contains_text, assert_has_a11y_role, assert_no_visible_text_overlap,
            assert_non_zero_area, assert_not_blank, assert_not_contains_text,
            assert_region_changed, assert_region_non_uniform, find_node_by_a11y,
        },
    },
};

type WsSender = tokio::sync::mpsc::UnboundedSender<Result<ProtocolEvent, MarketParticipantError>>;

fn make_perp_entry(symbol: &str, base_code: &str) -> (VenueRoute, VenueListingKey, CatalogEntry) {
    let route = cat::route(cat::VENUE, PERPETUAL_SCOPE);
    let base = cat::token(cat::VENUE, base_code);
    let quote = cat::token(cat::VENUE, "USDT");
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
    let key = cat::continuity_key(&route, symbol, BinanceProduct::Perpetual);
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
    let snapshot = ListingSnapshot::new(key.clone(), rules, ListingStatus::Trading, None, None, 0)
        .expect("perp snapshot");
    (
        route,
        key,
        CatalogEntry {
            instrument,
            listing,
            snapshot,
        },
    )
}

fn make_spot_entry(symbol: &str, base_code: &str) -> (VenueRoute, VenueListingKey, CatalogEntry) {
    let route = cat::spot_route();
    let instrument = cat::spot_token(cat::VENUE, base_code, "USDT");
    let mut entry = cat::entry(&route, instrument, symbol);
    entry.snapshot.rules.common.price.tick =
        Tick::try_from("0.01".parse::<Quantity>().expect("tick")).expect("tick");
    let key = entry.listing.key.clone();
    (route, key, entry)
}

fn build_connector(
    runtime: &tokio::runtime::Handle,
    adapter: Arc<FakeMarketAdapter>,
    load_binance: bool,
    catalogs: &[(VenueRoute, Vec<CatalogEntry>)],
) -> Arc<MarketParticipantsConnector> {
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
    }));
    let snapshot = ConfigNotification::new(Arc::new(MarketParticipantNetworkSnapshot::default()));
    let catalog = Arc::new(Catalog::new());
    let connector = MarketParticipantsConnector::new_with_fake_adapters(
        MarketParticipantsConnectorInput::new(transport, snapshot).with_runtime(runtime.clone()),
        catalog,
        vec![adapter],
    )
    .expect("connector");
    if load_binance {
        connector
            .load_fixture(&definitions(&[VenueId::Binance]), &[], catalogs)
            .expect("load fixture");
    }
    Arc::new(connector)
}

fn make_native_candle(
    listing: &VenueListingKey,
    timestamp: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
) -> NativeListing<NativeCandlestick> {
    NativeListing::new(
        listing.clone(),
        NativeCandlestick {
            timestamp,
            open: format!("{open:.2}").parse::<Price>().expect("open"),
            high: format!("{high:.2}").parse::<Price>().expect("high"),
            low: format!("{low:.2}").parse::<Price>().expect("low"),
            close: format!("{close:.2}").parse::<Price>().expect("close"),
            volume: format!("{volume:.2}").parse::<Quantity>().expect("volume"),
        },
    )
}

fn generate_candle_series(
    listing: &VenueListingKey,
    start_ts: i64,
    step_ms: i64,
    count: usize,
    base_price: f64,
) -> Vec<NativeListing<NativeCandlestick>> {
    let mut out = Vec::with_capacity(count);
    let mut prev_close = base_price;
    for i in 0..count {
        let wave = ((i as f64) * 0.45).sin() * 120.0 + ((i as f64) * 0.13).cos() * 65.0;
        let open = prev_close;
        let close = (base_price + wave + (i as f64) * 4.5).max(10.0);
        let high = open.max(close) + 38.0 + ((i % 5) as f64) * 7.0;
        let low = (open.min(close) - 34.0 - ((i % 4) as f64) * 6.0).max(5.0);
        let volume = 120.0 + ((i * 37) % 400) as f64;
        out.push(make_native_candle(
            listing,
            start_ts + (i as i64) * step_ms,
            open,
            high,
            low,
            close,
            volume,
        ));
        prev_close = close;
    }
    out
}

fn tab_spec(
    selection: Option<InstrumentSelection>,
    config: CandlestickTabConfig,
) -> InstrumentTabSpec {
    InstrumentTabSpec {
        id: TabId::generate(),
        selection,
        pinned: true,
        config: Some(VersionedWidgetConfig::encode(&config).expect("encode tab config")),
    }
}

fn chart_canvas_rect(harness: &WidgetTestHarness) -> LogicalRect {
    let node = find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "Candlestick")
        .expect("candlestick canvas node");
    LogicalRect::new(px(node.x), px(node.y), px(node.width), px(node.height))
}

#[test]
fn config_defaults_sanitization_and_v1_round_trip() {
    let cfg: CandlestickConfig = CandlestickTabConfig::default();
    assert_eq!(cfg.timeframe, TimeFrame::Minute1);
    assert_eq!(cfg.adjustment, Adjustment::None);
    assert!(cfg.indicator.ma.enabled);
    assert_eq!(
        cfg.indicator
            .ma
            .lines
            .iter()
            .map(|l| l.period)
            .collect::<Vec<_>>(),
        vec![5, 10, 20]
    );
    assert!(!cfg.indicator.ema.enabled);
    assert_eq!(
        cfg.indicator
            .ema
            .lines
            .iter()
            .map(|l| l.period)
            .collect::<Vec<_>>(),
        vec![12]
    );
    assert!(cfg.indicator.vol.enabled);
    assert!(!cfg.indicator.macd.enabled);
    assert_eq!(cfg.indicator.macd.short_period, 12);
    assert_eq!(cfg.indicator.macd.long_period, 26);
    assert_eq!(cfg.indicator.macd.signal_period, 9);
    assert!(cfg.indicator.macd.dif);
    assert!(cfg.indicator.macd.dea);
    assert!(!cfg.indicator.rsi.enabled);
    assert_eq!(
        cfg.indicator
            .rsi
            .lines
            .iter()
            .map(|l| l.period)
            .collect::<Vec<_>>(),
        vec![6, 12, 24]
    );
    assert!(!cfg.indicator.kdj.enabled);
    assert_eq!(cfg.indicator.kdj.period, 9);
    assert_eq!(cfg.indicator.kdj.smoothing_1, 3);
    assert_eq!(cfg.indicator.kdj.smoothing_2, 3);
    assert!(cfg.indicator.kdj.k && cfg.indicator.kdj.d && cfg.indicator.kdj.j);

    let mut dirty = CandlestickTabConfig {
        timeframe: TimeFrame::Hour4,
        adjustment: Adjustment::Forward,
        indicator: CandlestickIndicatorConfig {
            ma: candlestick::LineSeriesIndicatorConfig {
                enabled: true,
                lines: Vec::new(),
            },
            ema: candlestick::LineSeriesIndicatorConfig {
                enabled: true,
                lines: vec![
                    IndicatorLineConfig::new(0, 0),
                    IndicatorLineConfig::new(999, 1),
                ],
            },
            rsi: candlestick::LineSeriesIndicatorConfig {
                enabled: true,
                lines: Vec::new(),
            },
            macd: candlestick::MacdIndicatorConfig {
                enabled: true,
                short_period: 0,
                long_period: 999,
                signal_period: 700,
                dif: true,
                dea: false,
            },
            kdj: candlestick::KdjIndicatorConfig {
                enabled: true,
                period: 0,
                smoothing_1: 600,
                smoothing_2: 0,
                k: true,
                d: true,
                j: false,
            },
            ..CandlestickIndicatorConfig::default()
        },
    };
    dirty.sanitize();
    assert_eq!(dirty.indicator.ma.lines.len(), 1);
    assert_eq!(dirty.indicator.rsi.lines.len(), 1);
    assert_eq!(dirty.indicator.ema.lines[0].period, PERIOD_MIN);
    assert_eq!(dirty.indicator.ema.lines[1].period, PERIOD_MAX);
    assert_eq!(dirty.indicator.macd.short_period, PERIOD_MIN);
    assert_eq!(dirty.indicator.macd.long_period, PERIOD_MAX);
    assert_eq!(dirty.indicator.macd.signal_period, PERIOD_MAX);
    assert_eq!(dirty.indicator.kdj.period, PERIOD_MIN);
    assert_eq!(dirty.indicator.kdj.smoothing_1, PERIOD_MAX);
    assert_eq!(dirty.indicator.kdj.smoothing_2, PERIOD_MIN);

    let encoded = VersionedWidgetConfig::encode(&dirty).expect("encode");
    let decoded: CandlestickTabConfig = encoded.decode();
    assert_eq!(decoded, dirty);
}

#[test]
fn initial_history_live_ws_updates_hover_zoom_pan_and_older_prefetch() {
    let (perp_route, btc_key, btc_entry) = make_perp_entry("BTCUSDT", "BTC");
    let (spot_route, eth_key, eth_entry) = make_spot_entry("ETHUSDT", "ETH");

    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    let call_log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let ws_tx_slot: Arc<Mutex<Option<WsSender>>> = Arc::new(Mutex::new(None));
    let older_fetches = Arc::new(AtomicUsize::new(0));

    let base_ts: i64 = 1_710_000_000_000;
    let initial_bars = generate_candle_series(&btc_key, base_ts, 60_000, 90, 64_000.0);
    let older_bars = generate_candle_series(&btc_key, base_ts - 60 * 60_000, 60_000, 60, 62_500.0);
    let expected_last_close = initial_bars.last().expect("last bar").data.close;

    let log_sub = Arc::clone(&call_log);
    let tx_slot_sub = Arc::clone(&ws_tx_slot);
    adapter.on_subscribe(move |_route, req| {
        if matches!(req, ProtocolRequest::SubscribeCandlesticks(_)) {
            log_sub.lock().expect("lock").push("subscribe".to_owned());
            let (tx, handle) = subscription_channel();
            *tx_slot_sub.lock().expect("lock") = Some(tx);
            Ok(handle)
        } else {
            Err(MarketParticipantError::Configuration(
                "unexpected sub".into(),
            ))
        }
    });

    let log_exec = Arc::clone(&call_log);
    let init_clone = initial_bars.clone();
    let older_clone = older_bars.clone();
    let older_counter = Arc::clone(&older_fetches);
    adapter.on_execute(move |_route, req| match req {
        ProtocolRequest::FetchCandlesticks(q) => {
            log_exec.lock().expect("lock").push("fetch".to_owned());
            if q.end_timestamp.is_some() {
                older_counter.fetch_add(1, Ordering::SeqCst);
                Ok(ProtocolResponse::Candlesticks(older_clone.clone()))
            } else {
                Ok(ProtocolResponse::Candlesticks(init_clone.clone()))
            }
        }
        _ => Err(MarketParticipantError::Configuration(
            "unexpected exec".into(),
        )),
    });

    let selection = InstrumentSelection {
        listing: btc_key.clone(),
    };
    let adapter_for_setup = Arc::clone(&adapter);
    let catalogs = vec![
        (perp_route.clone(), vec![btc_entry]),
        (spot_route.clone(), vec![eth_entry]),
    ];

    let mut harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_spec(Some(selection), CandlestickTabConfig::default())],
        0,
        move |rt, services, _host| {
            let connector = build_connector(rt, adapter_for_setup, true, &catalogs);
            services.insert(connector);
        },
    );

    let last_close_str = format!(
        "{:.2}",
        expected_last_close.inner() as f64 / 1_000_000_000_000_000_000.0
    );
    let last_close_tail = &last_close_str[last_close_str.len().saturating_sub(5)..];
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("C ") && t.contains(last_close_tail))
    });
    harness.pump_until_idle(30);

    {
        let log = call_log.lock().expect("lock");
        assert!(log.len() >= 2, "expected subscribe + fetch, got {:?}", *log);
        assert_eq!(log[0], "subscribe");
        assert_eq!(log[1], "fetch");
    }

    assert_has_a11y_role(harness.window(), accesskit::Role::Canvas, "Candlestick");
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "1m");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Chart settings");
    assert_contains_text(harness.window(), "WS ");
    assert_no_visible_text_overlap(harness.window());

    let canvas = chart_canvas_rect(&harness);
    let img_initial = harness.readback();
    assert_not_blank(&img_initial);
    assert_region_non_uniform(&img_initial, canvas);

    let live_ts = base_ts + 90 * 60_000;
    let live_bar = make_native_candle(
        &btc_key, live_ts, 64_500.0, 68_420.0, 64_400.0, 68_123.45, 980.0,
    );
    ws_tx_slot
        .lock()
        .expect("lock")
        .as_ref()
        .expect("ws sender")
        .send(Ok(ProtocolEvent::Candlestick(live_bar)))
        .expect("send live candle");

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68,123.45"))
    });
    harness.pump_until_idle(60);
    let img_after_live = harness.readback();
    assert_region_changed(&img_initial, &img_after_live, canvas, 0.002);

    let cx = canvas.origin.x.value() + canvas.size.width.value() * 0.45;
    let cy = canvas.origin.y.value() + canvas.size.height.value() * 0.42;
    harness.hover(cx, cy);
    harness.pump_frames(2, 16.6);
    let img_hover = harness.readback();
    assert_region_changed(&img_after_live, &img_hover, canvas, 0.001);
    assert_no_visible_text_overlap(harness.window());

    harness.wheel_px(cx, cy, 0.0, -180.0, Modifiers::empty());
    harness.wheel_px(cx, cy, 0.0, -180.0, Modifiers::empty());
    harness.wheel_px(cx, cy, 0.0, -180.0, Modifiers::empty());
    let img_zoomed = harness.readback();
    assert_region_changed(&img_hover, &img_zoomed, canvas, 0.005);

    let drag_start = (
        canvas.origin.x.value() + canvas.size.width.value() * 0.20,
        cy,
    );
    let drag_end = (
        canvas.origin.x.value() + canvas.size.width.value() * 0.90,
        cy,
    );
    harness.drag(drag_start, drag_end, 3);
    let img_panned = harness.readback();
    assert_region_changed(&img_zoomed, &img_panned, canvas, 0.005);

    for _ in 0..2 {
        harness.drag(drag_start, drag_end, 2);
    }
    harness.pump_until(Duration::from_secs(3), |_| {
        older_fetches.load(Ordering::SeqCst) >= 1
    });
    harness.pump_until_idle(40);
    let _ = eth_key;
}

#[test]
fn indicator_panel_toggle_and_enabling_macd_rsi_updates_dom_and_pixels() {
    let (perp_route, btc_key, btc_entry) = make_perp_entry("BTCUSDT", "BTC");
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    let bars = generate_candle_series(&btc_key, 1_710_000_000_000, 60_000, 80, 50_000.0);
    let keep_tx: Arc<Mutex<Vec<WsSender>>> = Arc::new(Mutex::new(Vec::new()));
    let keep_tx_sub = Arc::clone(&keep_tx);

    adapter.on_subscribe(move |_route, _req| {
        let (tx, handle) = subscription_channel();
        keep_tx_sub.lock().expect("lock").push(tx);
        Ok(handle)
    });
    adapter.on_execute(move |_route, _req| Ok(ProtocolResponse::Candlesticks(bars.clone())));

    let selection = InstrumentSelection { listing: btc_key };
    let catalogs = vec![(perp_route, vec![btc_entry])];

    let mut harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_spec(Some(selection), CandlestickTabConfig::default())],
        0,
        move |rt, services, _host| {
            services.insert(build_connector(rt, adapter, true, &catalogs));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("VOL "))
    });
    harness.pump_until_idle(30);

    let before_panel_img = harness.readback();
    assert_not_contains_text(harness.window(), "MACD(");

    harness.click_a11y(accesskit::Role::Button, "Chart settings");
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::Region, "Chart settings");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "MA");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "EMA");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "VOL");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "MACD");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "RSI");
    assert_has_a11y_role(harness.window(), accesskit::Role::CheckBox, "KDJ");
    assert_no_visible_text_overlap(harness.window());

    let canvas_with_panel = chart_canvas_rect(&harness);
    let img_before_macd = harness.readback();

    harness.click_a11y(accesskit::Role::CheckBox, "MACD");
    harness.click_a11y(accesskit::Role::CheckBox, "RSI");
    harness.click_a11y(accesskit::Role::CheckBox, "EMA");
    harness.click_a11y(accesskit::Role::CheckBox, "KDJ");
    harness.pump_frames(2, 16.6);

    assert_contains_text(harness.window(), "MACD(12,26,9)");
    assert_contains_text(harness.window(), "RSI (6)");
    assert_contains_text(harness.window(), "KDJ(9,3,3)");
    assert_no_visible_text_overlap(harness.window());

    let img_after_macd_rsi = harness.readback();
    assert_region_changed(
        &img_before_macd,
        &img_after_macd_rsi,
        canvas_with_panel,
        0.01,
    );

    harness.click_a11y(accesskit::Role::Button, "Add line MA");
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "MA30");

    let saved = harness
        .spy
        .last_saved_document()
        .expect("saved workspace document");
    let active_ws = saved
        .entries
        .iter()
        .find(|e| Some(&e.id) == saved.active.as_ref())
        .expect("active workspace");
    let decoded_cfg = match &active_ws.layout {
        WorkspaceLayout::Pane { pane } => match &pane.content {
            PaneContentSpec::TabbedWidget {
                tabs, active_tab, ..
            } => tabs[*active_tab]
                .config
                .clone()
                .expect("encoded tab config")
                .decode::<CandlestickTabConfig>(),
            other => panic!("unexpected pane content: {other:?}"),
        },
        other => panic!("unexpected layout: {other:?}"),
    };
    assert!(decoded_cfg.indicator.macd.enabled);
    assert!(decoded_cfg.indicator.rsi.enabled);
    assert!(decoded_cfg.indicator.ema.enabled);
    assert!(decoded_cfg.indicator.kdj.enabled);
    assert_eq!(decoded_cfg.indicator.ma.lines.len(), 4);

    harness.click_a11y(accesskit::Role::Button, "Chart settings");
    harness.pump_frames(2, 16.6);
    let after_close_img = harness.readback();
    let full_rect = chart_canvas_rect(&harness);
    assert_region_changed(&before_panel_img, &after_close_img, full_rect, 0.01);
    harness.pump_until_idle(30);
}

#[test]
fn timeframe_adjustment_multi_tab_warm_cache_and_follow_group() {
    let (perp_route, btc_key, btc_entry) = make_perp_entry("BTCUSDT", "BTC");
    let (spot_route, eth_key, eth_entry) = make_spot_entry("ETHUSDT", "ETH");

    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    adapter.set_route_limits(
        perp_route.clone(),
        AdapterLimits {
            order_book_depth_limit: 1000,
            timeframes: vec![
                TimeFrame::Minute1,
                TimeFrame::Minute5,
                TimeFrame::Hour1,
                TimeFrame::Day1,
            ],
            adjustments: vec![Adjustment::None, Adjustment::Forward],
        },
    );
    adapter.set_route_limits(
        spot_route.clone(),
        AdapterLimits {
            order_book_depth_limit: 1000,
            timeframes: vec![TimeFrame::Minute1, TimeFrame::Minute5, TimeFrame::Hour1],
            adjustments: vec![Adjustment::None],
        },
    );

    let requested_queries: Arc<Mutex<Vec<(VenueListingKey, TimeFrame, Adjustment)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let block_btc_fetch = Arc::new(AtomicBool::new(false));

    let btc_bars = generate_candle_series(&btc_key, 1_710_000_000_000, 60_000, 60, 71_000.0);
    let eth_bars = generate_candle_series(&eth_key, 1_710_000_000_000, 60_000, 60, 3_400.0);
    let keep_tx: Arc<Mutex<Vec<WsSender>>> = Arc::new(Mutex::new(Vec::new()));
    let keep_tx_sub = Arc::clone(&keep_tx);

    adapter.on_subscribe(move |_route, _req| {
        let (tx, handle) = subscription_channel();
        keep_tx_sub.lock().expect("lock").push(tx);
        Ok(handle)
    });

    let q_log = Arc::clone(&requested_queries);
    let block_flag = Arc::clone(&block_btc_fetch);
    let btc_key_exec = btc_key.clone();
    let btc_bars_exec = btc_bars.clone();
    let eth_bars_exec = eth_bars.clone();
    adapter.on_execute(move |_route, req| match req {
        ProtocolRequest::FetchCandlesticks(q) => {
            q_log
                .lock()
                .expect("lock")
                .push((q.listing.clone(), q.timeframe, q.adjustment));
            if q.listing == btc_key_exec {
                if block_flag.load(Ordering::SeqCst) {
                    return Err(MarketParticipantError::Configuration("blocked".into()));
                }
                Ok(ProtocolResponse::Candlesticks(btc_bars_exec.clone()))
            } else {
                Ok(ProtocolResponse::Candlesticks(eth_bars_exec.clone()))
            }
        }
        _ => Err(MarketParticipantError::Configuration("unexpected".into())),
    });

    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };
    let eth_sel = InstrumentSelection {
        listing: eth_key.clone(),
    };

    let tab_btc = tab_spec(Some(btc_sel.clone()), CandlestickTabConfig::default());
    let tab_eth = tab_spec(Some(eth_sel.clone()), CandlestickTabConfig::default());
    let tab_btc_id = tab_btc.id.clone();
    let tab_eth_id = tab_eth.id.clone();

    let catalogs = vec![
        (perp_route.clone(), vec![btc_entry]),
        (spot_route.clone(), vec![eth_entry]),
    ];

    let mut harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_btc, tab_eth],
        0,
        move |rt, services, _host| {
            services.insert(build_connector(rt, adapter, true, &catalogs));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("71,"))
    });
    harness.pump_until_idle(30);

    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "No adjustment");

    harness.click_a11y(accesskit::Role::ComboBox, "1m");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "5m");
    harness.pump_until(Duration::from_secs(3), |_| {
        requested_queries
            .lock()
            .expect("lock")
            .iter()
            .any(|(_, tf, _)| *tf == TimeFrame::Minute5)
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "5m");

    harness.click_a11y(accesskit::Role::ComboBox, "No adjustment");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "Forward adjusted");
    harness.pump_until(Duration::from_secs(3), |_| {
        requested_queries
            .lock()
            .expect("lock")
            .iter()
            .any(|(_, _, adj)| *adj == Adjustment::Forward)
    });
    harness.pump_until_idle(30);

    let pane_id = harness.primary_pane.clone();
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.stage_mut().activate_tab(
            &pane_id,
            &tab_eth_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("3,"))
    });
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::ComboBox, "No adjustment").is_none()
    );
    harness.pump_until_idle(30);

    block_btc_fetch.store(true, Ordering::SeqCst);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.stage_mut().activate_tab(
            &pane_id,
            &tab_btc_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "71,");
    assert_region_non_uniform(&harness.readback(), chart_canvas_rect(&harness));

    block_btc_fetch.store(false, Ordering::SeqCst);
    let ws1_id = harness.manager.active_id().clone();
    let ws2_id = {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("win");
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
    assert_ne!(ws1_id, ws2_id);

    block_btc_fetch.store(true, Ordering::SeqCst);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.switch_workspace(
            &ws1_id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "71,");

    block_btc_fetch.store(false, Ordering::SeqCst);
    let second_pane = {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("win");
        let mut env = StageEnv::new(window, reactive, &harness.registry, &harness.host);
        let new_pane = harness
            .manager
            .split_pane(
                &pane_id,
                SplitOrientation::Horizontal,
                SplitPlacement::After,
                &mut env,
            )
            .expect("split pane");
        assert!(harness.manager.set_pane_widget(
            &new_pane,
            &CandlestickWidget::DESCRIPTOR.id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
        assert!(harness.manager.stage_mut().set_pane_follow_group(
            &pane_id,
            Some(FollowGroup::GROUP_1),
            window,
            reactive,
            &harness.host,
        ));
        assert!(harness.manager.stage_mut().set_pane_follow_group(
            &new_pane,
            Some(FollowGroup::GROUP_1),
            window,
            reactive,
            &harness.host,
        ));
        new_pane
    };
    harness.pump_frames(2, 16.6);

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.stage_mut().activate_tab(
            &pane_id,
            &tab_eth_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frames(2, 16.6);

    let doc = harness.manager.snapshot_document();
    let active_ws = doc
        .entries
        .iter()
        .find(|e| Some(&e.id) == doc.active.as_ref())
        .expect("active workspace");
    let second_pane_has_eth = layout_pane_has_selection(&active_ws.layout, &second_pane, &eth_sel);
    assert!(
        second_pane_has_eth,
        "follow group must sync second pane to ETH"
    );
}

fn layout_pane_has_selection(
    layout: &WorkspaceLayout,
    pane_id: &PaneId,
    expected: &InstrumentSelection,
) -> bool {
    match layout {
        WorkspaceLayout::Pane { pane } => {
            if &pane.id != pane_id {
                return false;
            }
            match &pane.content {
                PaneContentSpec::TabbedWidget {
                    tabs, active_tab, ..
                } => tabs.get(*active_tab).and_then(|t| t.selection.as_ref()) == Some(expected),
                _ => false,
            }
        }
        WorkspaceLayout::Split { head, tail, .. } => {
            layout_pane_has_selection(head, pane_id, expected)
                || layout_pane_has_selection(tail, pane_id, expected)
        }
    }
}

#[test]
fn error_retry_recovery_and_empty_waiting_states() {
    let (perp_route, btc_key, btc_entry) = make_perp_entry("BTCUSDT", "BTC");
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    let connector_slot: Arc<Mutex<Option<Arc<MarketParticipantsConnector>>>> =
        Arc::new(Mutex::new(None));
    let slot_setup = Arc::clone(&connector_slot);
    let adapter_setup = Arc::clone(&adapter);

    let mut empty_harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_spec(None, CandlestickTabConfig::default())],
        0,
        move |rt, services, _host| {
            let connector = build_connector(rt, adapter_setup, false, &[]);
            *slot_setup.lock().expect("lock") = Some(Arc::clone(&connector));
            services.insert(connector);
        },
    );
    empty_harness.pump_frames(2, 16.6);
    assert_contains_text(
        empty_harness.window(),
        "This market has not been loaded yet",
    );

    connector_slot
        .lock()
        .expect("lock")
        .as_ref()
        .expect("connector")
        .load_fixture(
            &definitions(&[VenueId::Binance]),
            &[],
            &[(perp_route.clone(), vec![btc_entry.clone()])],
        )
        .expect("load fixture");
    empty_harness.bump_catalog();
    empty_harness.pump_frames(2, 16.6);
    assert_contains_text(
        empty_harness.window(),
        "Select an instrument from the picker in the top left",
    );
    empty_harness.pump_until_idle(20);

    let should_fail = Arc::new(AtomicBool::new(true));
    let return_empty = Arc::new(AtomicBool::new(false));
    let fail_exec = Arc::clone(&should_fail);
    let empty_exec = Arc::clone(&return_empty);
    let bars = generate_candle_series(&btc_key, 1_710_000_000_000, 60_000, 40, 60_000.0);

    let err_adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    let err_keep_tx: Arc<Mutex<Vec<WsSender>>> = Arc::new(Mutex::new(Vec::new()));
    let err_keep_sub = Arc::clone(&err_keep_tx);
    err_adapter.on_subscribe(move |_route, _req| {
        let (tx, handle) = subscription_channel();
        err_keep_sub.lock().expect("lock").push(tx);
        Ok(handle)
    });
    err_adapter.on_execute(move |_route, _req| {
        if fail_exec.load(Ordering::SeqCst) {
            Err(MarketParticipantError::Configuration(
                "simulated upstream outage".into(),
            ))
        } else if empty_exec.load(Ordering::SeqCst) {
            Ok(ProtocolResponse::Candlesticks(Vec::new()))
        } else {
            Ok(ProtocolResponse::Candlesticks(bars.clone()))
        }
    });

    let selection = InstrumentSelection { listing: btc_key };
    let catalogs = vec![(perp_route, vec![btc_entry])];
    let mut err_harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_spec(
            Some(selection.clone()),
            CandlestickTabConfig::default(),
        )],
        0,
        move |rt, services, _host| {
            services.insert(build_connector(rt, err_adapter, true, &catalogs));
        },
    );

    err_harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("simulated upstream outage"))
    });
    assert_has_a11y_role(err_harness.window(), accesskit::Role::Button, "Retry");

    let retry_btn = find_node_by_a11y(err_harness.window(), accesskit::Role::Button, "Retry")
        .expect("retry button node");
    let retry_cx = retry_btn.x + retry_btn.width * 0.5;
    let retry_cy = retry_btn.y + retry_btn.height * 0.5;
    let hit = err_harness
        .window()
        .hitboxes
        .hit_test(ui_core::math::LogicalPoint::new(px(retry_cx), px(retry_cy)));
    assert!(
        hit.is_some(),
        "retry button at ({retry_cx},{retry_cy}) [{:.1}x{:.1}] had no hitbox (viewport {:?})",
        retry_btn.width,
        retry_btn.height,
        err_harness.window().viewport
    );

    should_fail.store(false, Ordering::SeqCst);
    err_harness.click_a11y(accesskit::Role::Button, "Retry");
    err_harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("60,"))
    });
    err_harness.pump_until_idle(30);

    let empty_adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    let empty_keep_tx: Arc<Mutex<Vec<WsSender>>> = Arc::new(Mutex::new(Vec::new()));
    let empty_keep_sub = Arc::clone(&empty_keep_tx);
    empty_adapter.on_subscribe(move |_, _| {
        let (tx, handle) = subscription_channel();
        empty_keep_sub.lock().expect("lock").push(tx);
        Ok(handle)
    });
    empty_adapter.on_execute(|_, _| Ok(ProtocolResponse::Candlesticks(Vec::new())));
    let (_, empty_key, empty_entry) = make_perp_entry("BTCUSDT", "BTC");
    let empty_catalogs = vec![(cat::route(cat::VENUE, PERPETUAL_SCOPE), vec![empty_entry])];
    let mut no_data_harness = WidgetTestHarness::for_tabbed_widget::<CandlestickWidget>(
        vec![tab_spec(
            Some(InstrumentSelection { listing: empty_key }),
            CandlestickTabConfig::default(),
        )],
        0,
        move |rt, services, _host| {
            services.insert(build_connector(rt, empty_adapter, true, &empty_catalogs));
        },
    );
    no_data_harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    no_data_harness.pump_until_idle(20);
}

#[test]
fn standard_ui_gates_timezone_locale_and_idle() {
    let (perp_route, btc_key, btc_entry) = make_perp_entry("BTCUSDT", "BTC");
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    let bars = generate_candle_series(&btc_key, 1_710_028_800_000, 3_600_000, 60, 62_000.0);
    let gates_keep_tx: Arc<Mutex<Vec<WsSender>>> = Arc::new(Mutex::new(Vec::new()));
    let gates_keep_sub = Arc::clone(&gates_keep_tx);

    adapter.on_subscribe(move |_, _| {
        let (tx, handle) = subscription_channel();
        gates_keep_sub.lock().expect("lock").push(tx);
        Ok(handle)
    });
    adapter.on_execute(move |_, _| Ok(ProtocolResponse::Candlesticks(bars.clone())));

    let cfg = CandlestickTabConfig {
        timeframe: TimeFrame::Hour1,
        ..CandlestickTabConfig::default()
    };
    let selection = InstrumentSelection { listing: btc_key };
    let catalogs = vec![(perp_route, vec![btc_entry])];

    let mut registry = WidgetRegistry::new();
    registry
        .register_tabbed::<CandlestickWidget>()
        .expect("register");
    let pane_id = PaneId::generate();
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Gates"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: pane_id,
                    content: PaneContentSpec::TabbedWidget {
                        widget_id: SmolStr::new(CandlestickWidget::DESCRIPTOR.id.as_str()),
                        tabs: vec![tab_spec(Some(selection), cfg)],
                        active_tab: 0,
                    },
                    follow_group: None,
                },
            },
        }],
    };

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, _host| {
            services.insert(build_connector(rt, adapter, true, &catalogs));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("62,"))
    });
    harness.pump_until_idle(30);

    let utc_texts = harness.visible_texts();
    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    harness.pump_frames(2, 16.6);
    let plus8_texts = harness.visible_texts();
    assert_ne!(
        utc_texts, plus8_texts,
        "timezone change must update X-axis ticks"
    );
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(LanguageCode::ZhCn);
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::Canvas, "K 线图");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(LanguageCode::En);
    harness.pump_frames(2, 16.6);

    harness.run_standard_ui_gates();
    harness.set_reduce_motion(true);
    harness.pump_until_idle(30);

    if let Some(container) = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
    {
        assert_non_zero_area(harness.window(), container);
    }
}
