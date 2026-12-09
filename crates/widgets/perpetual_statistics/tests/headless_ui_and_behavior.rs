use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use app_config::{
    widget::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion, decode_or_default},
    workspace::{
        FollowGroup, InstrumentTabSpec, PaneContentSpec, PaneSpec, SplitOrientation,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceLayout, WorkspacesDocument,
    },
};
use app_config_provider::notification::ConfigNotification;
use i18n::language::codes::LanguageCode;
use market_participants_connector::{
    adapter::{
        request::ProtocolRequest,
        response::{
            NativeListing, NativeLongShortRatio, NativeOpenInterest, NativeTakerVolume,
            ProtocolResponse,
        },
    },
    catalog::{batch::CatalogEntry, store::Catalog, test_support as cat},
    connector::{MarketParticipantsConnector, MarketParticipantsConnectorInput},
    error::MarketParticipantError,
    market::timeframe::StatisticsTimeFrame,
    runtime::MarketParticipantNetworkSnapshot,
    test_support::{FakeMarketAdapter, definitions},
};
use market_participants_model::{
    asset::{DerivativeUnderlying, UnderlyingRef},
    decimal::{Fraction, Quantity, Ratio, Tick},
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
    routing::CapabilityId,
    settlement::{ContractSize, ContractUnit, DerivativePnlModel},
};
use network::transport::hub::{TransportHub, TransportPolicy};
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
use ui_core::{
    event::InputKind,
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
    tree::NodeId,
};
use ui_kit::prelude::*;
use widget::{
    descriptor::{InstrumentCapabilitySpec, InstrumentKindFilter, InstrumentRole, WidgetCategory},
    identity::{PaneId, TabId, WidgetId, WorkspaceId},
    pane::{SplitPlacement, StageEnv},
    prelude::*,
    registry::WidgetRegistry,
    test_support::{
        WidgetTestHarness, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
        assert_region_changed, assert_region_non_uniform, find_node_by_a11y,
    },
};

const BASE_TS_MS: i64 = 1_704_067_200_000;

fn binance_perp_route() -> VenueRoute {
    cat::route("binance", "usd-m-perp")
}

fn parse_qty(text: &str) -> Quantity {
    text.parse().expect("valid quantity")
}

fn parse_ratio(text: &str) -> Ratio {
    text.parse().expect("valid ratio")
}

fn parse_tick(text: &str) -> Tick {
    text.parse().expect("valid tick")
}

fn perp_entry(route: &VenueRoute, base_code: &str, quote_code: &str, symbol: &str) -> CatalogEntry {
    let base = cat::token(cat::VENUE, base_code);
    let quote = cat::token(cat::VENUE, quote_code);
    let contract_size = ContractSize::new(
        ContractUnit::asset_quantity(Quantity::from(1_u8), quote.clone())
            .expect("valid contract unit"),
    )
    .expect("valid contract size");
    let reference = PriceReferenceTerms {
        underlying: UnderlyingRef::Asset(base.clone()),
        quote_asset: quote.clone(),
        basis: PriceBasis::PerAssetUnit,
        observation: ReferenceObservation {
            source: ReferenceSourceId::new("binance").expect("valid ref source"),
            kind: ReferenceObservationKind::Mark,
        },
        aggregation: ReferenceAggregation::Direct,
        session: ReferenceSessionConvention::Continuous,
        settlement: ReferenceSettlementConvention::Continuous,
        schema_version: ReferenceTermsVersion::new("v1").expect("valid ref version"),
    }
    .reference_id()
    .expect("valid ref id");
    let instrument = Instrument::new(InstrumentTerms::Perpetual(
        PerpetualTerms::new(
            DerivativeUnderlying::new(UnderlyingRef::Asset(base.clone()), reference),
            quote.clone(),
            quote.clone(),
            contract_size,
            DerivativePnlModel::Linear,
            None,
        )
        .expect("valid perp terms"),
    ))
    .expect("valid perp instrument");
    let key = cat::continuity_key(route, symbol, BinanceProduct::Perpetual);
    let listing = VenueListing::new(
        key.clone(),
        *instrument.id(),
        Some(NativeSymbol::new(symbol).expect("valid symbol")),
        Vec::new(),
        VenueListingIdentifiers::Binance(BinanceListingIdentifiers {
            product: BinanceProduct::Perpetual,
            future_series: None,
            option_series: None,
        }),
    )
    .expect("valid listing");
    let initial = Fraction::new(parse_ratio("0.1")).expect("valid initial fraction");
    let maintenance = Fraction::new(parse_ratio("0.05")).expect("valid maintenance fraction");
    let rules = TradingRules {
        common: CommonTradingRules {
            price: PriceRule {
                quote_asset: quote.clone(),
                basis: PriceBasis::PerAssetUnit,
                tick: parse_tick("0.01"),
                minimum: None,
                maximum: None,
            },
            quantity: QuantityRule {
                unit: QuantityUnit::AssetUnits { asset: base },
                step: parse_qty("0.01"),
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
                        .expect("valid margin profile"),
                    vec![
                        LeverageTier::new(Quantity::from(1_000_u64), 10, maintenance)
                            .expect("valid tier"),
                    ],
                )
                .expect("valid margin terms"),
            ),
            funding: FundingSchedule::new(FundingInterval::Adaptive, None, None, quote)
                .expect("valid funding"),
            open_interest_cap: None,
        })),
    };
    let snapshot = ListingSnapshot::new(key, rules, ListingStatus::Trading, None, None, 0)
        .expect("valid snapshot");
    CatalogEntry {
        instrument,
        listing,
        snapshot,
    }
}

fn spot_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> CatalogEntry {
    let mut entry = cat::entry(route, cat::spot_token("binance", base, quote), symbol);
    entry.snapshot.rules.common.price.tick = parse_tick("0.01");
    entry.snapshot.rules.common.quantity.step = parse_qty("0.001");
    entry
}

fn build_connector(
    runtime: &tokio::runtime::Handle,
    adapter: Arc<FakeMarketAdapter>,
    routes_entries: Vec<(VenueRoute, Vec<CatalogEntry>)>,
) -> Arc<MarketParticipantsConnector> {
    let transport = Arc::new(TransportHub::new(TransportPolicy::default()));
    let snapshot = ConfigNotification::new(Arc::new(MarketParticipantNetworkSnapshot::default()));
    let catalog = Arc::new(Catalog::new());
    let connector = MarketParticipantsConnector::new_with_fake_adapters(
        MarketParticipantsConnectorInput::new(transport, snapshot).with_runtime(runtime.clone()),
        catalog,
        vec![adapter],
    )
    .expect("build connector");
    if !routes_entries.is_empty() {
        connector
            .load_fixture(&definitions(&[VenueId::Binance]), &[], &routes_entries)
            .expect("load fixture");
    }
    Arc::new(connector)
}

fn sample_open_interest(
    key: &VenueListingKey,
    base_qty: f64,
    base_notional: f64,
) -> Vec<NativeListing<NativeOpenInterest>> {
    (0..30)
        .map(|i| {
            let qty = format!("{:.2}", base_qty + (i as f64) * 12.5);
            let notional = format!("{:.2}", base_notional + (i as f64) * 550_000.0);
            NativeListing::new(
                key.clone(),
                NativeOpenInterest {
                    quantity: parse_qty(&qty),
                    notional: Some(parse_qty(&notional)),
                    timestamp: BASE_TS_MS + (i as i64) * 300_000,
                },
            )
        })
        .collect()
}

fn sample_ratios(
    key: &VenueListingKey,
    base_ratio: f64,
) -> Vec<NativeListing<NativeLongShortRatio>> {
    (0..30)
        .map(|i| {
            let ratio_val = base_ratio + ((i % 7) as f64) * 0.08;
            let text = format!("{ratio_val:.3}");
            NativeListing::new(
                key.clone(),
                NativeLongShortRatio {
                    ratio: parse_ratio(&text),
                    timestamp: BASE_TS_MS + (i as i64) * 300_000,
                },
            )
        })
        .collect()
}

fn sample_taker_volume(
    key: &VenueListingKey,
    base_buy: f64,
    base_sell: f64,
) -> Vec<NativeListing<NativeTakerVolume>> {
    (0..30)
        .map(|i| {
            let buy = format!("{:.2}", base_buy + ((i % 5) as f64) * 45.25);
            let sell = format!("{:.2}", base_sell + ((i % 4) as f64) * 38.50);
            NativeListing::new(
                key.clone(),
                NativeTakerVolume {
                    buy: parse_qty(&buy),
                    sell: parse_qty(&sell),
                    timestamp: BASE_TS_MS + (i as i64) * 300_000,
                },
            )
        })
        .collect()
}

fn tab_spec(
    selection: Option<InstrumentSelection>,
    config: &PerpetualStatisticsTabConfig,
) -> InstrumentTabSpec {
    InstrumentTabSpec {
        id: TabId::generate(),
        selection,
        pinned: true,
        config: Some(VersionedWidgetConfig::encode(config).expect("encode config")),
    }
}

fn extract_first_tab_config(doc: &WorkspacesDocument) -> PerpetualStatisticsTabConfig {
    let entry = doc.entries.first().expect("workspace entry");
    let WorkspaceLayout::Pane { pane } = &entry.layout else {
        panic!("expected single pane layout");
    };
    let PaneContentSpec::TabbedWidget { tabs, .. } = &pane.content else {
        panic!("expected tabbed widget");
    };
    let encoded = tabs[0].config.clone().expect("encoded tab config");
    encoded.decode::<PerpetualStatisticsTabConfig>()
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

struct SpotPublisherWidget;

impl InstrumentTabWidget for SpotPublisherWidget {
    type TabConfig = SpotPublisherConfig;
    type TabWarm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.test.spot_publisher"),
        "widget.names.order_book",
        WidgetCategory::Market,
        IconName::Layers,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(
        CapabilityId::OrderBook,
    )));

    fn mount_view(_body_slot: NodeId, _toolbar_slot: NodeId, _ctx: &mut WidgetContext<'_>) -> Self {
        Self
    }

    fn activate_tab(
        &mut self,
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        tab.status = WidgetStatusState::Ready;
        tab.has_content = true;
        ctx.set_status(WidgetStatusState::Ready, true);
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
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
            InstrumentRole::TabbedFollow(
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
    assert_eq!(encoded.schema_version(), WidgetConfigSchemaVersion::V1);
    let encoded_json = serde_json::to_string(&PerpetualStatisticsTabConfig {
        timeframe: StatisticsTimeFrame::Hour4,
    })
    .expect("serialize config");
    assert!(encoded_json.contains("\"timeframe\":\"4h\""));
    let decoded: PerpetualStatisticsTabConfig = encoded.decode();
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
    let route = binance_perp_route();
    let key = cat::continuity_key(&route, "BTCUSDT", BinanceProduct::Perpetual);
    let base_asset = cat::token(cat::VENUE, "BTC");
    let quote_asset = cat::token(cat::VENUE, "USDT");

    let mut raw_oi = Vec::new();
    raw_oi.push(
        market_participants_model::market::book::ListingOpenInterest {
            listing: key.clone(),
            quantity: market_participants_model::market::units::MarketQuantity {
                value: parse_qty("99.0"),
                unit: QuantityUnit::AssetUnits {
                    asset: base_asset.clone(),
                },
            },
            notional: None,
            timestamp: 0,
        },
    );
    for i in 0..35 {
        raw_oi.push(
            market_participants_model::market::book::ListingOpenInterest {
                listing: key.clone(),
                quantity: market_participants_model::market::units::MarketQuantity {
                    value: parse_qty(&format!("{}.00", 100 + i)),
                    unit: QuantityUnit::AssetUnits {
                        asset: base_asset.clone(),
                    },
                },
                notional: Some(market_participants_model::market::units::MarketQuantity {
                    value: parse_qty(&format!("{}.00", 1_000 + i * 10)),
                    unit: QuantityUnit::Notional {
                        asset: quote_asset.clone(),
                    },
                }),
                timestamp: BASE_TS_MS + (i as i64) * 300_000,
            },
        );
    }
    raw_oi.push(
        market_participants_model::market::book::ListingOpenInterest {
            listing: key.clone(),
            quantity: market_participants_model::market::units::MarketQuantity {
                value: parse_qty("777.00"),
                unit: QuantityUnit::AssetUnits { asset: base_asset },
            },
            notional: None,
            timestamp: BASE_TS_MS + 34 * 300_000,
        },
    );

    let normalized_oi = normalize_open_interest(raw_oi).expect("normalize open interest");
    let StatisticsSeries::OpenInterest(points) = normalized_oi else {
        panic!("expected OpenInterest series");
    };
    assert_eq!(points.len(), usize::from(POINT_LIMIT));
    assert_eq!(points[0].timestamp, BASE_TS_MS + 5 * 300_000);
    assert_eq!(points[29].timestamp, BASE_TS_MS + 34 * 300_000);
    assert_eq!(points[29].quantity, parse_qty("777.00"));

    let raw_ratios = vec![
        market_participants_model::market::book::ListingLongShortRatio {
            listing: key.clone(),
            ratio: parse_ratio("0"),
            timestamp: BASE_TS_MS,
        },
        market_participants_model::market::book::ListingLongShortRatio {
            listing: key,
            ratio: parse_ratio("1.5"),
            timestamp: BASE_TS_MS + 300_000,
        },
    ];
    let normalized_ratio = normalize_long_short_ratio(raw_ratios).expect("normalize ratios");
    assert_eq!(normalized_ratio.len(), 2);
    assert_eq!(ratio_shares(parse_ratio("0")), None);
    let (long_s, short_s) = ratio_shares(parse_ratio("1.5")).expect("valid ratio shares");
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

fn verify_widget_end_to_end<W: InstrumentTabWidget<TabConfig = PerpetualStatisticsTabConfig>>(
    expected_legend: &[&str],
    expected_stat_fragment: &str,
    expected_tooltip_fragment: &str,
    test_market_scheme_swap: bool,
) {
    let route = binance_perp_route();
    let btc_entry = perp_entry(&route, "BTC", "USDT", "BTCUSDT");
    let btc_key = btc_entry.listing.key.clone();
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    {
        let btc_key = btc_key.clone();
        adapter.on_execute(move |_route, req| match req {
            ProtocolRequest::FetchOpenInterest(_) => Ok(ProtocolResponse::OpenInterest(
                sample_open_interest(&btc_key, 1_200.0, 48_000_000.0),
            )),
            ProtocolRequest::FetchTopTraderAccountRatio(_) => Ok(
                ProtocolResponse::LongShortRatios(sample_ratios(&btc_key, 1.35)),
            ),
            ProtocolRequest::FetchTopTraderPositionRatio(_) => Ok(
                ProtocolResponse::LongShortRatios(sample_ratios(&btc_key, 1.50)),
            ),
            ProtocolRequest::FetchLongShortRatio(_) => Ok(ProtocolResponse::LongShortRatios(
                sample_ratios(&btc_key, 1.15),
            )),
            ProtocolRequest::FetchTakerVolume(_) => Ok(ProtocolResponse::TakerVolumes(
                sample_taker_volume(&btc_key, 520.0, 410.0),
            )),
            other => panic!("unexpected request: {other:?}"),
        });
    }

    let tabs = vec![tab_spec(
        Some(btc_sel),
        &PerpetualStatisticsTabConfig::default(),
    )];
    let mut harness =
        WidgetTestHarness::for_tabbed_widget::<W>(tabs, 0, move |runtime, services, _host| {
            let connector = build_connector(runtime, adapter, vec![(route, vec![btc_entry])]);
            services.insert(connector);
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
        assert_region_changed(&intl_img, &asia_img, rect, 0.01);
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
    let btc_entry = perp_entry(&route, "BTC", "USDT", "BTCUSDT");
    let btc_key = btc_entry.listing.key.clone();
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let seen_timeframes: Arc<Mutex<Vec<StatisticsTimeFrame>>> = Arc::new(Mutex::new(Vec::new()));
    let call_counter = Arc::new(AtomicUsize::new(0));
    let fail_next = Arc::new(AtomicBool::new(false));
    let return_empty = Arc::new(AtomicBool::new(false));

    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    {
        let btc_key = btc_key.clone();
        let seen_timeframes = Arc::clone(&seen_timeframes);
        let call_counter = Arc::clone(&call_counter);
        let fail_next = Arc::clone(&fail_next);
        let return_empty = Arc::clone(&return_empty);
        adapter.on_execute(move |_route, req| {
            let ProtocolRequest::FetchOpenInterest(query) = req else {
                panic!("expected FetchOpenInterest");
            };
            seen_timeframes.lock().unwrap().push(query.timeframe);
            let call = call_counter.fetch_add(1, Ordering::AcqRel) + 1;
            if fail_next.swap(false, Ordering::AcqRel) {
                return Err(MarketParticipantError::RateLimited {
                    retry_after_ms: Some(1_000),
                    remaining_quota: Some(0),
                });
            }
            if return_empty.load(Ordering::Acquire) {
                return Ok(ProtocolResponse::OpenInterest(Vec::new()));
            }
            let base = match (query.timeframe, call) {
                (StatisticsTimeFrame::Hour1, _) => 4_000.0,
                (_, n) if n >= 2 => 2_500.0,
                _ => 1_000.0,
            };
            Ok(ProtocolResponse::OpenInterest(sample_open_interest(
                &btc_key,
                base,
                base * 40_000.0,
            )))
        });
    }

    let mut harness = WidgetTestHarness::for_tabbed_widget::<OpenInterestWidget>(
        vec![tab_spec(
            Some(btc_sel.clone()),
            &PerpetualStatisticsTabConfig::default(),
        )],
        0,
        move |runtime, services, _host| {
            let connector = build_connector(
                runtime,
                adapter,
                vec![(route.clone(), vec![btc_entry.clone()])],
            );
            services.insert(connector);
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
    let mut select_harness = WidgetTestHarness::for_tabbed_widget::<TakerVolumeWidget>(
        vec![tab_spec(None, &PerpetualStatisticsTabConfig::default())],
        0,
        |_runtime, _services, _host| {},
    );
    select_harness.pump_frames(2, 16.6);
    assert_contains_text(select_harness.window(), "Select instrument");
    assert_not_contains_text(select_harness.window(), "<p");
    select_harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(select_harness.window(), "选择标的");
    select_harness.set_language(LanguageCode::En);
    assert_no_visible_text_overlap(select_harness.window());
    select_harness.click_a11y(accesskit::Role::Button, "Add instrument tab");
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
    let btc_entry = perp_entry(&route, "BTC", "USDT", "BTCUSDT");
    let btc_key = btc_entry.listing.key.clone();
    let btc_sel = InstrumentSelection {
        listing: btc_key.clone(),
    };

    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    {
        let btc_key = btc_key.clone();
        adapter.on_execute(move |_route, _req| {
            Ok(ProtocolResponse::TakerVolumes(sample_taker_volume(
                &btc_key, 300.0, 250.0,
            )))
        });
    }

    let connector_holder: Arc<Mutex<Option<Arc<MarketParticipantsConnector>>>> =
        Arc::new(Mutex::new(None));
    let holder_for_setup = Arc::clone(&connector_holder);
    let mut harness = WidgetTestHarness::for_tabbed_widget::<TakerVolumeWidget>(
        vec![tab_spec(
            Some(btc_sel),
            &PerpetualStatisticsTabConfig::default(),
        )],
        0,
        move |runtime, services, _host| {
            let connector = build_connector(runtime, adapter, Vec::new());
            *holder_for_setup.lock().unwrap() = Some(Arc::clone(&connector));
            services.insert(connector);
        },
    );

    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), "Market participant");
    assert_no_visible_text_overlap(harness.window());
    harness.pump_until_idle(30);

    let connector = connector_holder.lock().unwrap().clone().expect("connector");
    connector
        .load_fixture(
            &definitions(&[VenueId::Binance]),
            &[],
            &[(route, vec![btc_entry])],
        )
        .expect("load perpetual fixture dynamically");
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
    let spot_route = cat::spot_route();
    let btc_perp = perp_entry(&perp_route, "BTC", "USDT", "BTCUSDT");
    let eth_perp = perp_entry(&perp_route, "ETH", "USDT", "ETHUSDT");
    let btc_spot = spot_entry(&spot_route, "BTC", "USDT", "BTCUSDT");

    let btc_perp_key = btc_perp.listing.key.clone();
    let eth_perp_key = eth_perp.listing.key.clone();
    let btc_spot_key = btc_spot.listing.key.clone();

    let btc_perp_sel = InstrumentSelection {
        listing: btc_perp_key.clone(),
    };
    let eth_perp_sel = InstrumentSelection {
        listing: eth_perp_key.clone(),
    };
    let btc_spot_sel = InstrumentSelection {
        listing: btc_spot_key.clone(),
    };

    let block_btc = Arc::new(AtomicBool::new(false));
    let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
    {
        let btc_perp_key = btc_perp_key.clone();
        let eth_perp_key = eth_perp_key.clone();
        let block_btc = Arc::clone(&block_btc);
        adapter.on_execute(move |_route, req| match req {
            ProtocolRequest::FetchOpenInterest(query) => {
                if query.listing == btc_perp_key {
                    if block_btc.load(Ordering::Acquire) {
                        return Err(MarketParticipantError::Configuration("gated".into()));
                    }
                    Ok(ProtocolResponse::OpenInterest(sample_open_interest(
                        &btc_perp_key,
                        1_100.0,
                        44_000_000.0,
                    )))
                } else if query.listing == eth_perp_key {
                    Ok(ProtocolResponse::OpenInterest(sample_open_interest(
                        &eth_perp_key,
                        8_200.0,
                        24_000_000.0,
                    )))
                } else {
                    panic!("unexpected listing: {:?}", query.listing);
                }
            }
            ProtocolRequest::FetchTakerVolume(query) => {
                if query.listing == btc_perp_key {
                    Ok(ProtocolResponse::TakerVolumes(sample_taker_volume(
                        &btc_perp_key,
                        400.0,
                        320.0,
                    )))
                } else if query.listing == eth_perp_key {
                    Ok(ProtocolResponse::TakerVolumes(sample_taker_volume(
                        &eth_perp_key,
                        9_100.0,
                        7_400.0,
                    )))
                } else {
                    panic!("unexpected taker volume listing: {:?}", query.listing);
                }
            }
            other => panic!("unexpected request: {other:?}"),
        });
    }

    let btc_tab_id = TabId::generate();
    let eth_tab_id = TabId::generate();
    let initial_tabs = vec![
        InstrumentTabSpec {
            id: btc_tab_id.clone(),
            selection: Some(btc_perp_sel.clone()),
            pinned: true,
            config: Some(
                VersionedWidgetConfig::encode(&PerpetualStatisticsTabConfig::default()).unwrap(),
            ),
        },
        InstrumentTabSpec {
            id: eth_tab_id.clone(),
            selection: Some(eth_perp_sel.clone()),
            pinned: true,
            config: Some(
                VersionedWidgetConfig::encode(&PerpetualStatisticsTabConfig::default()).unwrap(),
            ),
        },
    ];

    let mut registry = WidgetRegistry::new();
    registry
        .register_tabbed::<OpenInterestWidget>()
        .expect("register open_interest");
    registry
        .register_tabbed::<TakerVolumeWidget>()
        .expect("register taker_volume");
    registry
        .register_tabbed::<SpotPublisherWidget>()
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
                    content: PaneContentSpec::TabbedWidget {
                        widget_id: SmolStr::new_static("kytrix.open_interest"),
                        tabs: initial_tabs,
                        active_tab: 0,
                    },
                    follow_group: Some(FollowGroup::GROUP_1),
                },
            },
        }],
    };

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |runtime, services, _host| {
            let connector = build_connector(
                runtime,
                adapter,
                vec![
                    (perp_route, vec![btc_perp, eth_perp]),
                    (spot_route, vec![btc_spot]),
                ],
            );
            services.insert(connector);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("1,462.50"))
    });
    harness.pump_until_idle(60);

    let (follower_pane_id, spot_pane_id) = {
        let (window, reactive) = harness
            .headless
            .app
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
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().activate_tab(
            &primary_pane_id,
            &eth_tab_id,
            window,
            reactive,
            &harness.host,
        ));
    }

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("8,562.50"))
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Buy Volume (ETH)"))
    });
    let follower_headers = harness
        .manager
        .stage()
        .pane_tab_headers(&follower_pane_id, &harness.host)
        .expect("follower headers");
    assert!(
        follower_headers
            .iter()
            .any(|t| t.active && t.selection.as_ref() == Some(&eth_perp_sel))
    );

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(
            harness
                .manager
                .stage_mut()
                .add_tab(
                    &spot_pane_id,
                    Some(btc_spot_sel.clone()),
                    true,
                    window,
                    reactive,
                    &harness.host,
                )
                .is_some()
        );
    }
    harness.pump_frames(3, 16.6);

    let primary_headers_after_spot = harness
        .manager
        .stage()
        .pane_tab_headers(&primary_pane_id, &harness.host)
        .expect("primary headers after spot broadcast");
    assert!(
        !primary_headers_after_spot
            .iter()
            .any(|t| t.selection.as_ref() == Some(&btc_spot_sel)),
        "OpenInterestWidget must strictly reject Spot Follow broadcasts"
    );
    assert!(
        primary_headers_after_spot
            .iter()
            .any(|t| t.active && t.selection.as_ref() == Some(&eth_perp_sel))
    );

    let follower_headers_after_spot = harness
        .manager
        .stage()
        .pane_tab_headers(&follower_pane_id, &harness.host)
        .expect("follower headers after spot broadcast");
    assert!(
        !follower_headers_after_spot
            .iter()
            .any(|t| t.selection.as_ref() == Some(&btc_spot_sel)),
        "TakerVolumeWidget must strictly reject Spot Follow broadcasts"
    );
    assert!(
        follower_headers_after_spot
            .iter()
            .any(|t| t.active && t.selection.as_ref() == Some(&eth_perp_sel))
    );

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(
            !harness.manager.stage_mut().replace_tab_selection(
                &primary_pane_id,
                &eth_tab_id,
                btc_spot_sel,
                window,
                reactive,
                &harness.host,
            ),
            "replace_tab_selection must reject Spot instrument"
        );
    }

    block_btc.store(true, Ordering::Release);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().activate_tab(
            &primary_pane_id,
            &btc_tab_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "1,462.50");

    let _ws2_id = {
        let (window, reactive) = harness
            .headless
            .app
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
    assert_contains_text(harness.window(), "Amount (BTC)");
    assert_contains_text(harness.window(), "1,462.50");

    block_btc.store(false, Ordering::Release);
    harness.pump_until_idle(60);
    assert_no_visible_text_overlap(harness.window());
}
