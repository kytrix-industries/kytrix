use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use app_config::{
    widget::VersionedWidgetConfig,
    workspace::{
        FollowGroup, InstrumentTabSpec, PaneContentSpec, PaneSpec, SplitOrientation, SplitRatio,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceLayout, WorkspacesDocument,
    },
};
use app_config_provider::notification::ConfigNotification;
use candlestick::{CandlestickIndicatorConfig, CandlestickTabConfig};
use i18n::language::codes::LanguageCode;
use kytrix_proto::{
    event as proto_event,
    types::v1::{self as proto_types, cryptocurrency_etf as proto_etf},
};
use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    fake_server::{FakeKytrixServer, FakeServiceState},
};
use market_participants_connector::{
    adapter::{
        request::ProtocolRequest,
        response::{
            NativeCandlestick, NativeListing, NativeOpenInterest, NativeOrderBook, NativeTicker,
            NativeTrade, ProtocolResponse,
        },
    },
    catalog::{
        batch::CatalogEntry, registry::asset::AssetTerms, store::Catalog, test_support as cat,
    },
    connector::{MarketParticipantsConnector, MarketParticipantsConnectorInput},
    error::MarketParticipantError,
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
    market::{
        book::MarketSequence,
        selection::InstrumentSelection,
        units::{MarketTradeId, QuantityUnit, Side},
    },
    reference::{
        PriceReferenceTerms, ReferenceAggregation, ReferenceObservation, ReferenceObservationKind,
        ReferenceSessionConvention, ReferenceSettlementConvention,
    },
    settlement::{ContractSize, ContractUnit, DerivativePnlModel},
};
use network::transport::hub::{TransportHub, TransportPolicy};
use news::{NewsSoundPlayer, NewsSoundPlayerHandle};
use smol_str::SmolStr;
use time::{Date, Month};
use ui_core::{
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use ui_kit::theme::Appearance;
use watch_list::WatchListConfig;
use widget::{
    identity::{PaneId, TabId, WorkspaceId},
    test_support::WidgetTestHarness,
};
use widget_registry::build_registry;

struct SilentPlayer;

impl NewsSoundPlayer for SilentPlayer {
    fn play(&self) {}
}

fn parse_price(s: &str) -> Price {
    s.parse().expect("price")
}

fn parse_qty(s: &str) -> Quantity {
    s.parse().expect("qty")
}

fn parse_tick(s: &str) -> Tick {
    s.parse().expect("tick")
}

fn make_perp_entry(symbol: &str, base_code: &str) -> (VenueRoute, VenueListingKey, CatalogEntry) {
    let route = cat::route(cat::VENUE, PERPETUAL_SCOPE);
    let base = cat::token(cat::VENUE, base_code);
    let quote = cat::token(cat::VENUE, "USDT");
    let contract_size = ContractSize::new(
        ContractUnit::asset_quantity(Quantity::from(1_u8), quote.clone()).expect("unit"),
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
        schema_version: ReferenceTermsVersion::new("v1").expect("ver"),
    }
    .reference_id()
    .expect("ref id");
    let instrument = Instrument::new(InstrumentTerms::Perpetual(
        PerpetualTerms::new(
            DerivativeUnderlying::new(UnderlyingRef::Asset(base.clone()), reference),
            quote.clone(),
            quote.clone(),
            contract_size,
            DerivativePnlModel::Linear,
            None,
        )
        .expect("perp"),
    ))
    .expect("instrument");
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
    .expect("listing");
    let initial = Fraction::new("0.1".parse::<Ratio>().expect("r")).expect("f");
    let maintenance = Fraction::new("0.05".parse::<Ratio>().expect("r")).expect("f");
    let rules = TradingRules {
        common: CommonTradingRules {
            price: PriceRule {
                quote_asset: quote.clone(),
                basis: PriceBasis::PerAssetUnit,
                tick: parse_tick("0.10"),
                minimum: None,
                maximum: None,
            },
            quantity: QuantityRule {
                unit: QuantityUnit::AssetUnits { asset: base },
                step: parse_qty("0.001"),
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
        .expect("snapshot");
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

fn make_spot_entry(
    route: &VenueRoute,
    base: &str,
    symbol: &str,
) -> (VenueListingKey, CatalogEntry) {
    let mut entry = cat::entry(route, cat::spot_token("binance", base, "USDT"), symbol);
    entry.snapshot.rules.common.price.tick = parse_tick("0.01");
    entry.snapshot.rules.common.quantity.step = parse_qty("0.001");
    let key = entry.listing.key.clone();
    (key, entry)
}

fn build_candles(key: &VenueListingKey) -> Vec<NativeListing<NativeCandlestick>> {
    let mut out = Vec::with_capacity(72);
    let mut price = 94_200.0_f64;
    let base_ts = 1_760_000_000_000_i64;
    for i in 0..72_i64 {
        let wave = ((i as f64) * 0.31).sin() * 420.0 + ((i as f64) * 0.13).cos() * 240.0;
        let open = price;
        let close = (94_100.0 + (i as f64) * 38.0 + wave).max(91_000.0);
        let high = open.max(close) + 140.0 + ((i * 19) % 180) as f64;
        let low = open.min(close) - 130.0 - ((i * 23) % 160) as f64;
        let vol = 48.0 + ((i * 37) % 140) as f64;
        out.push(NativeListing::new(
            key.clone(),
            NativeCandlestick {
                timestamp: base_ts + i * 900_000,
                open: parse_price(&format!("{open:.2}")),
                high: parse_price(&format!("{high:.2}")),
                low: parse_price(&format!("{low:.2}")),
                close: parse_price(&format!("{close:.2}")),
                volume: parse_qty(&format!("{vol:.3}")),
            },
        ));
        price = close;
    }
    out
}

fn build_order_book(key: &VenueListingKey) -> NativeListing<NativeOrderBook> {
    let asks = (0..18)
        .map(|i| {
            let p = 96_842.50 + (i as f64) * 0.50;
            let q = 0.85 + ((i * 17) % 11) as f64 * 0.62;
            serde_json::from_value(serde_json::json!({
                "price": format!("{p:.2}"),
                "quantity": format!("{q:.3}"),
            }))
            .expect("ask level")
        })
        .collect::<Vec<_>>();
    let bids = (0..18)
        .map(|i| {
            let p = 96_841.90 - (i as f64) * 0.50;
            let q = 0.95 + ((i * 13) % 12) as f64 * 0.58;
            serde_json::from_value(serde_json::json!({
                "price": format!("{p:.2}"),
                "quantity": format!("{q:.3}"),
            }))
            .expect("bid level")
        })
        .collect::<Vec<_>>();
    NativeListing::new(
        key.clone(),
        NativeOrderBook {
            sequence: MarketSequence::Numeric(402_918),
            timestamp: Some(1_760_064_900_000),
            bids,
            asks,
        },
    )
}

fn build_trades(key: &VenueListingKey) -> Vec<NativeListing<NativeTrade>> {
    let base_ts = 1_760_064_800_000_i64;
    (0..32_u64)
        .map(|i| {
            let side = if i % 3 == 0 { Side::Sell } else { Side::Buy };
            let p = 96_842.0 + ((i as f64 * 0.4).sin() * 6.5);
            let q = 0.045 + ((i * 7) % 15) as f64 * 0.13;
            NativeListing::new(
                key.clone(),
                NativeTrade {
                    id: MarketTradeId::Numeric(9_000 + i),
                    price: parse_price(&format!("{p:.2}")),
                    quantity: parse_qty(&format!("{q:.3}")),
                    side,
                    timestamp: base_ts + (i as i64) * 1_850,
                },
            )
        })
        .collect()
}

fn build_open_interest(key: &VenueListingKey) -> Vec<NativeListing<NativeOpenInterest>> {
    let base_ts = 1_760_000_000_000_i64;
    (0..30_i64)
        .map(|i| {
            let qty = 88_400.0 + (i as f64) * 290.0 + ((i as f64) * 0.45).sin() * 720.0;
            let notional = qty * 96_800.0;
            NativeListing::new(
                key.clone(),
                NativeOpenInterest {
                    quantity: parse_qty(&format!("{qty:.2}")),
                    notional: Some(parse_qty(&format!("{notional:.2}"))),
                    timestamp: base_ts + i * 300_000,
                },
            )
        })
        .collect()
}

fn render_market_page(out_dir: &Path) {
    let (perp_route, btc_perp_key, btc_perp_entry) = make_perp_entry("BTCUSDT", "BTC");
    let (_, eth_perp_key, eth_perp_entry) = make_perp_entry("ETHUSDT", "ETH");
    let spot_route = cat::spot_route();
    let spot_specs: [(&str, &str, &str, &str, &str); 12] = [
        ("BTC", "BTCUSDT", "94200.00", "96842.20", "4850000000"),
        ("ETH", "ETHUSDT", "3380.00", "3518.40", "2640000000"),
        ("SOL", "SOLUSDT", "212.50", "226.85", "1820000000"),
        ("XRP", "XRPUSDT", "2.64", "2.49", "1240000000"),
        ("BNB", "BNBUSDT", "682.00", "698.30", "980000000"),
        ("DOGE", "DOGEUSDT", "0.342", "0.328", "840000000"),
        ("SUI", "SUIUSDT", "4.12", "4.48", "720000000"),
        ("AVAX", "AVAXUSDT", "41.80", "40.25", "560000000"),
        ("LINK", "LINKUSDT", "24.10", "25.92", "490000000"),
        ("ADA", "ADAUSDT", "0.985", "0.942", "430000000"),
        ("ARB", "ARBUSDT", "0.842", "0.896", "340000000"),
        ("NEAR", "NEARUSDT", "5.62", "5.89", "280000000"),
    ];
    let mut spot_entries = Vec::with_capacity(spot_specs.len());
    let mut spot_tickers = Vec::with_capacity(spot_specs.len());
    let mut watch_keys = Vec::new();
    let mut terms = vec![
        AssetTerms::CryptoToken(cat::token_terms("binance", "USDT")),
        AssetTerms::CryptoToken(cat::token_terms("binance", "BTC")),
        AssetTerms::CryptoToken(cat::token_terms("binance", "ETH")),
    ];
    for (idx, &(base, sym, open, close, vol)) in spot_specs.iter().enumerate() {
        if !matches!(base, "BTC" | "ETH") {
            terms.push(AssetTerms::CryptoToken(cat::token_terms("binance", base)));
        }
        let (key, entry) = make_spot_entry(&spot_route, base, sym);
        if idx < 6 {
            watch_keys.push(key.clone());
        }
        spot_entries.push(entry);
        let open_p = parse_price(open);
        let close_p = parse_price(close);
        let (low_p, high_p) = if open_p <= close_p {
            (open_p, close_p)
        } else {
            (close_p, open_p)
        };
        spot_tickers.push(NativeListing::new(
            key,
            NativeTicker {
                monotonic_id: Some(100),
                open: open_p,
                high: Some(high_p),
                low: Some(low_p),
                close: close_p,
                traded_quantity: None,
                traded_notional: Some(parse_qty(vol)),
            },
        ));
    }

    let btc_sel = InstrumentSelection {
        listing: btc_perp_key.clone(),
    };
    let eth_sel = InstrumentSelection {
        listing: eth_perp_key.clone(),
    };
    let fg1 = FollowGroup::new(1).ok();

    let candle_cfg = CandlestickTabConfig {
        indicator: CandlestickIndicatorConfig::default(),
        ..CandlestickTabConfig::default()
    };
    let candle_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::TabbedWidget {
            widget_id: SmolStr::new_static("kytrix.candlestick"),
            tabs: vec![
                InstrumentTabSpec {
                    id: TabId::generate(),
                    selection: Some(btc_sel.clone()),
                    pinned: true,
                    config: Some(VersionedWidgetConfig::encode(&candle_cfg).expect("cfg")),
                },
                InstrumentTabSpec {
                    id: TabId::generate(),
                    selection: Some(eth_sel),
                    pinned: true,
                    config: None,
                },
            ],
            active_tab: 0,
        },
        follow_group: fg1,
    };
    let oi_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::TabbedWidget {
            widget_id: SmolStr::new_static("kytrix.open_interest"),
            tabs: vec![InstrumentTabSpec {
                id: TabId::generate(),
                selection: Some(btc_sel.clone()),
                pinned: true,
                config: None,
            }],
            active_tab: 0,
        },
        follow_group: fg1,
    };
    let heatmap_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.volume_heatmap"),
            config: None,
        },
        follow_group: None,
    };
    let ob_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::TabbedWidget {
            widget_id: SmolStr::new_static("kytrix.order_book"),
            tabs: vec![InstrumentTabSpec {
                id: TabId::generate(),
                selection: Some(btc_sel.clone()),
                pinned: true,
                config: None,
            }],
            active_tab: 0,
        },
        follow_group: fg1,
    };
    let trade_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::TabbedWidget {
            widget_id: SmolStr::new_static("kytrix.market_trade"),
            tabs: vec![InstrumentTabSpec {
                id: TabId::generate(),
                selection: Some(btc_sel),
                pinned: true,
                config: None,
            }],
            active_tab: 0,
        },
        follow_group: fg1,
    };
    let watch_cfg = WatchListConfig {
        entries: watch_keys,
    };
    let watch_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.watch_list"),
            config: Some(VersionedWidgetConfig::encode(&watch_cfg).expect("watch cfg")),
        },
        follow_group: fg1,
    };

    let watch_pane_id = watch_pane.id.clone();
    let layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::new(0.60).expect("ratio"),
        head: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::new(0.62).expect("ratio"),
            head: Box::new(WorkspaceLayout::Pane { pane: candle_pane }),
            tail: Box::new(WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.46).expect("ratio"),
                head: Box::new(WorkspaceLayout::Pane { pane: oi_pane }),
                tail: Box::new(WorkspaceLayout::Pane { pane: heatmap_pane }),
            }),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::new(0.54).expect("ratio"),
            head: Box::new(WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.54).expect("ratio"),
                head: Box::new(WorkspaceLayout::Pane { pane: ob_pane }),
                tail: Box::new(WorkspaceLayout::Pane { pane: trade_pane }),
            }),
            tail: Box::new(WorkspaceLayout::Pane { pane: watch_pane }),
        }),
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Market Terminal"),
            layout,
        }],
    };

    let candles = Arc::new(build_candles(&btc_perp_key));
    let order_book = Arc::new(build_order_book(&btc_perp_key));
    let trades = Arc::new(build_trades(&btc_perp_key));
    let oi = Arc::new(build_open_interest(&btc_perp_key));
    let tickers_map: Arc<HashMap<VenueListingKey, NativeListing<NativeTicker>>> = Arc::new(
        spot_tickers
            .iter()
            .cloned()
            .map(|t| (t.listing.clone(), t))
            .collect(),
    );
    let all_spot_tickers = Arc::new(spot_tickers);

    let mut harness = WidgetTestHarness::for_workspace(
        build_registry().expect("registry"),
        doc,
        LogicalSize::new(px(1440.0), px(900.0)),
        HeadlessBackend::WgpuAuto,
        move |rt, services, host| {
            let adapter = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
            let c = Arc::clone(&candles);
            let ob = Arc::clone(&order_book);
            let tr = Arc::clone(&trades);
            let oi_c = Arc::clone(&oi);
            let all_t = Arc::clone(&all_spot_tickers);
            let map_t = Arc::clone(&tickers_map);
            let spot_r = spot_route.clone();
            let live_streams = Arc::new(std::sync::Mutex::new(Vec::new()));
            let live_streams_sub = Arc::clone(&live_streams);
            adapter.on_execute(move |route, req| match req {
                ProtocolRequest::FetchCandlesticks(_) => {
                    Ok(ProtocolResponse::Candlesticks((*c).clone()))
                }
                ProtocolRequest::FetchOrderBook(_) => {
                    Ok(ProtocolResponse::OrderBook((*ob).clone()))
                }
                ProtocolRequest::FetchTrades(_) => Ok(ProtocolResponse::Trades((*tr).clone())),
                ProtocolRequest::FetchOpenInterest(_) => {
                    Ok(ProtocolResponse::OpenInterest((*oi_c).clone()))
                }
                ProtocolRequest::FetchAllTickers(_) => {
                    if route == spot_r {
                        Ok(ProtocolResponse::Tickers((*all_t).clone()))
                    } else {
                        Ok(ProtocolResponse::Tickers(Vec::new()))
                    }
                }
                ProtocolRequest::FetchTicker(q) => map_t
                    .get(&q.listing)
                    .map(|t| ProtocolResponse::Ticker(t.clone()))
                    .ok_or_else(|| MarketParticipantError::Configuration("missing ticker".into())),
                _ => Err(MarketParticipantError::Configuration(
                    "unsupported request".into(),
                )),
            });
            adapter.on_subscribe(move |_route, _req| {
                let (tx, handle) = subscription_channel();
                live_streams_sub.lock().expect("streams").push(tx);
                Ok(handle)
            });

            let btc_key_fmt = btc_perp_key.clone();
            let eth_key_fmt = eth_perp_key.clone();
            host.actions.format_instrument = Arc::new(move |sel| {
                if sel.listing == btc_key_fmt {
                    SmolStr::new_static("BTC/USDT:USDT")
                } else if sel.listing == eth_key_fmt {
                    SmolStr::new_static("ETH/USDT:USDT")
                } else {
                    widget::services::default_format_instrument(sel)
                }
            });

            let transport = Arc::new(TransportHub::new(TransportPolicy::default()));
            let snapshot =
                ConfigNotification::new(Arc::new(MarketParticipantNetworkSnapshot::default()));
            let catalog = Arc::new(Catalog::new());
            let connector = MarketParticipantsConnector::new_with_fake_adapters(
                MarketParticipantsConnectorInput::new(transport, snapshot).with_runtime(rt.clone()),
                catalog,
                vec![adapter],
            )
            .expect("connector");
            cat::install_asset_terms(connector.catalog(), &terms);
            connector
                .load_fixture(
                    &definitions(&[VenueId::Binance]),
                    &[],
                    &[
                        (spot_route.clone(), spot_entries.clone()),
                        (
                            perp_route.clone(),
                            vec![btc_perp_entry.clone(), eth_perp_entry.clone()],
                        ),
                    ],
                )
                .expect("load fixture");
            services.insert(Arc::new(connector));
            host.catalog.bump();
        },
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        let joined = h.visible_texts().join(" ");
        joined.contains("96,842")
            && joined.contains("BTC/USDT")
            && joined.contains("AVAX")
            && joined.contains("2.49")
            && joined.contains("96840.9")
    });
    harness.pump_frames(6, 16.6);
    harness.save_png(out_dir.join("widgets_market_dark.png"));

    harness.set_appearance(Appearance::Light);
    harness.pump_frames(6, 16.6);
    harness.save_png(out_dir.join("widgets_market_light.png"));

    harness.set_appearance(Appearance::Dark);
    harness.set_language(LanguageCode::ZhCn);
    harness.pump_frames(4, 16.6);
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.open_gallery(
            &watch_pane_id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frames(6, 24.0);
    harness.save_png(out_dir.join("gallery_morph_mid_dark.png"));

    harness.pump_frames(14, 24.0);
    harness.save_png(out_dir.join("gallery_open_dark.png"));

    harness.set_appearance(Appearance::Light);
    harness.set_language(LanguageCode::En);
    harness.pump_frames(4, 16.6);
    harness.save_png(out_dir.join("gallery_open_light.png"));

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.close_gallery(
            None,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frames(5, 24.0);
    harness.save_png(out_dir.join("gallery_morph_mid_light.png"));
}

fn build_intel_state() -> FakeServiceState {
    let mut btc = HashMap::new();
    let start = Date::from_calendar_date(2026, Month::February, 10)
        .expect("date")
        .to_julian_day();
    for i in 0..38_i32 {
        let d = Date::from_julian_day(start + i).expect("day");
        let key = format!("{:04}-{:02}-{:02}", d.year(), d.month() as u8, d.day());
        let (ibit, fbtc) = if i % 4 == 0 {
            ("(84.2)".to_owned(), "(36.5)".to_owned())
        } else if i % 5 == 0 {
            ("312.6".to_owned(), "148.4".to_owned())
        } else {
            (
                format!("{:.1}", 95.0 + (i as f64) * 4.5),
                format!("{:.1}", 38.0 + ((i * 7) % 45) as f64),
            )
        };
        btc.insert(
            key,
            proto_etf::Btc {
                ibit,
                fbtc,
                ..Default::default()
            },
        );
    }

    let cal_events = vec![
        proto_types::FinancialCalendarEvent {
            year: 2026,
            month: 3,
            day: 19,
            seconds_of_day: Some(12 * 3600 + 30 * 60),
            country_code: "US".into(),
            name: "Initial Jobless Claims".into(),
            importance: proto_types::FinancialCalendarEventImportance::High as i32,
            reference: Some("W/E Mar 14".into()),
        },
        proto_types::FinancialCalendarEvent {
            year: 2026,
            month: 3,
            day: 19,
            seconds_of_day: Some(14 * 3600),
            country_code: "US".into(),
            name: "Philadelphia Fed Manufacturing Index".into(),
            importance: proto_types::FinancialCalendarEventImportance::Medium as i32,
            reference: Some("Mar".into()),
        },
        proto_types::FinancialCalendarEvent {
            year: 2026,
            month: 3,
            day: 19,
            seconds_of_day: Some(18 * 3600),
            country_code: "US".into(),
            name: "FOMC Rate Decision".into(),
            importance: proto_types::FinancialCalendarEventImportance::High as i32,
            reference: Some("Q1".into()),
        },
        proto_types::FinancialCalendarEvent {
            year: 2026,
            month: 3,
            day: 20,
            seconds_of_day: Some(7 * 3600),
            country_code: "UK".into(),
            name: "Retail Sales YoY".into(),
            importance: proto_types::FinancialCalendarEventImportance::Medium as i32,
            reference: Some("Feb".into()),
        },
        proto_types::FinancialCalendarEvent {
            year: 2026,
            month: 3,
            day: 20,
            seconds_of_day: Some(10 * 3600),
            country_code: "EU".into(),
            name: "Eurozone CPI Final YoY".into(),
            importance: proto_types::FinancialCalendarEventImportance::High as i32,
            reference: Some("Feb".into()),
        },
    ];

    FakeServiceState {
        etf: Ok(proto_types::CryptocurrencyEtf {
            btc,
            eth: HashMap::new(),
            sol: HashMap::new(),
            hype: HashMap::new(),
            timestamp: 1_773_900_000_000,
        }),
        fear_and_greed: Ok(proto_types::CoinMarketCapFearAndGreedIndex {
            current: 72,
            yesterday: Some(proto_types::CoinMarketCapFearAndGreedIndexPoint {
                date: "2026-03-18".into(),
                score: 68,
            }),
            last_week: Some(proto_types::CoinMarketCapFearAndGreedIndexPoint {
                date: "2026-03-12".into(),
                score: 54,
            }),
            last_month: Some(proto_types::CoinMarketCapFearAndGreedIndexPoint {
                date: "2026-02-19".into(),
                score: 41,
            }),
            last_year: Some(proto_types::CoinMarketCapFearAndGreedIndexPoint {
                date: "2025-03-19".into(),
                score: 79,
            }),
            yearly_high: Some(proto_types::CoinMarketCapFearAndGreedIndexPoint {
                date: "2025-11-20".into(),
                score: 91,
            }),
            yearly_low: Some(proto_types::CoinMarketCapFearAndGreedIndexPoint {
                date: "2026-01-14".into(),
                score: 18,
            }),
            timestamp: 1_773_900_000_000,
        }),
        pentagon_pizza: Ok(proto_types::PentagonPizzaIndex {
            defcon_level: 3,
            observed_at: 1_773_899_400_000,
            timestamp: 1_773_900_000_000,
        }),
        financial_calendar: Ok(proto_types::FinancialCalendar {
            events: cal_events,
            timestamp: 1_773_900_000_000,
        }),
        ..FakeServiceState::default()
    }
}

fn push_intel_streams(server: &FakeKytrixServer) {
    let ships = vec![
        proto_types::GlobalShippingChokepointShip {
            mmsi: 477_123_401,
            imo: 9_801_101,
            call_sign: "VRAB1".into(),
            name: "PACIFIC VOYAGER".into(),
            destination: "FUJAIRAH".into(),
            ship_type: 80,
            flag_mid: 477,
            draught: 145,
            dim_to_bow: 240,
            dim_to_stern: 90,
            dim_to_port: 30,
            dim_to_starboard: 30,
            eta_month: 3,
            eta_day: 20,
            eta_hour: 12,
            eta_minute: 0,
            static_updated_at: 1_773_899_000_000,
        },
        proto_types::GlobalShippingChokepointShip {
            mmsi: 636_222_109,
            imo: 9_742_880,
            call_sign: "D5KL8".into(),
            name: "NORDIC HORIZON".into(),
            destination: "SINGAPORE".into(),
            ship_type: 70,
            flag_mid: 636,
            draught: 112,
            dim_to_bow: 180,
            dim_to_stern: 45,
            dim_to_port: 18,
            dim_to_starboard: 18,
            eta_month: 3,
            eta_day: 21,
            eta_hour: 6,
            eta_minute: 30,
            static_updated_at: 1_773_899_000_000,
        },
        proto_types::GlobalShippingChokepointShip {
            mmsi: 219_555_014,
            imo: 9_654_321,
            call_sign: "OZMN4".into(),
            name: "MAERSK STRAIT".into(),
            destination: "JEBEL ALI".into(),
            ship_type: 70,
            flag_mid: 219,
            draught: 132,
            dim_to_bow: 260,
            dim_to_stern: 80,
            dim_to_port: 24,
            dim_to_starboard: 24,
            eta_month: 3,
            eta_day: 19,
            eta_hour: 22,
            eta_minute: 15,
            static_updated_at: 1_773_899_000_000,
        },
        proto_types::GlobalShippingChokepointShip {
            mmsi: 538_901_332,
            imo: 9_889_012,
            call_sign: "V7XY2".into(),
            name: "GULF STAR".into(),
            destination: "RAS TANURA".into(),
            ship_type: 80,
            flag_mid: 538,
            draught: 158,
            dim_to_bow: 250,
            dim_to_stern: 80,
            dim_to_port: 30,
            dim_to_starboard: 30,
            eta_month: 3,
            eta_day: 20,
            eta_hour: 4,
            eta_minute: 45,
            static_updated_at: 1_773_899_000_000,
        },
        proto_types::GlobalShippingChokepointShip {
            mmsi: 353_412_777,
            imo: 9_512_004,
            call_sign: "3FTR9".into(),
            name: "ORION ENERGY".into(),
            destination: "SOHAR".into(),
            ship_type: 84,
            flag_mid: 353,
            draught: 120,
            dim_to_bow: 210,
            dim_to_stern: 65,
            dim_to_port: 22,
            dim_to_starboard: 22,
            eta_month: 3,
            eta_day: 20,
            eta_hour: 9,
            eta_minute: 10,
            static_updated_at: 1_773_899_000_000,
        },
    ];
    let positions = vec![
        proto_types::GlobalShippingChokepointPosition {
            mmsi: 477_123_401,
            latitude: 26_480_000,
            longitude: 56_420_000,
            sog: 138,
            cog: 640,
            heading: 64,
            nav_status: 0,
            last_update: 1_773_900_000_000,
        },
        proto_types::GlobalShippingChokepointPosition {
            mmsi: 636_222_109,
            latitude: 26_120_000,
            longitude: 56_850_000,
            sog: 152,
            cog: 1_320,
            heading: 132,
            nav_status: 0,
            last_update: 1_773_900_000_000,
        },
        proto_types::GlobalShippingChokepointPosition {
            mmsi: 219_555_014,
            latitude: 26_610_000,
            longitude: 56_180_000,
            sog: 125,
            cog: 2_580,
            heading: 258,
            nav_status: 0,
            last_update: 1_773_900_000_000,
        },
        proto_types::GlobalShippingChokepointPosition {
            mmsi: 538_901_332,
            latitude: 25_940_000,
            longitude: 55_620_000,
            sog: 0,
            cog: 3_600,
            heading: 511,
            nav_status: 1,
            last_update: 1_773_900_000_000,
        },
        proto_types::GlobalShippingChokepointPosition {
            mmsi: 353_412_777,
            latitude: 25_680_000,
            longitude: 57_120_000,
            sog: 141,
            cog: 3_150,
            heading: 315,
            nav_status: 0,
            last_update: 1_773_900_000_000,
        },
    ];
    server.push_event(proto_event::Event::GlobalShippingChokepointEvent(
        proto_types::GlobalShippingChokepointEvent {
            area: proto_types::GlobalShippingChokepointArea::Hormuz as i32,
            epoch: 1,
            keyframe: true,
            sequence: 1,
            base: 0,
            ships,
            positions,
            removed: Vec::new(),
            timestamp: 1_773_900_000_000,
        },
    ));

    let items = [
        (
            1_773_899_900_000_i64,
            proto_types::NewsKind::Crypto,
            Some("Spot Bitcoin ETFs record $461M single-day net inflow"),
            "Institutional demand accelerates across IBIT and FBTC as BTC breaks above $96,800.",
        ),
        (
            1_773_899_600_000_i64,
            proto_types::NewsKind::Political,
            Some("Strait of Hormuz maritime transit advisory updated"),
            "Commercial tanker traffic remains steady across eastbound and westbound lanes.",
        ),
        (
            1_773_899_200_000_i64,
            proto_types::NewsKind::General,
            Some("Federal Reserve holds policy rate steady ahead of Q2"),
            "Updated projections keep two rate adjustments on the table for the second half.",
        ),
    ];
    for (ts, kind, title, content) in items {
        server.push_event(proto_event::Event::News(proto_types::News {
            timestamp: ts,
            title: title.map(ToOwned::to_owned),
            content: content.to_owned(),
            kind: kind as i32,
        }));
    }
}

fn render_intel_page(out_dir: &Path) {
    let map_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.global_shipping_chokepoint"),
            config: None,
        },
        follow_group: None,
    };
    let etf_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.cryptocurrency_etf"),
            config: None,
        },
        follow_group: None,
    };
    let fg_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.coin_market_cap_fear_and_greed_index"),
            config: None,
        },
        follow_group: None,
    };
    let pizza_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.pentagon_pizza_index"),
            config: None,
        },
        follow_group: None,
    };
    let cal_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.financial_calendar"),
            config: None,
        },
        follow_group: None,
    };
    let news_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.news"),
            config: None,
        },
        follow_group: None,
    };

    let layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::new(0.52).expect("ratio"),
        head: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::new(0.56).expect("ratio"),
            head: Box::new(WorkspaceLayout::Pane { pane: map_pane }),
            tail: Box::new(WorkspaceLayout::Pane { pane: etf_pane }),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::new(0.46).expect("ratio"),
            head: Box::new(WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.56).expect("ratio"),
                head: Box::new(WorkspaceLayout::Pane { pane: fg_pane }),
                tail: Box::new(WorkspaceLayout::Pane { pane: pizza_pane }),
            }),
            tail: Box::new(WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.54).expect("ratio"),
                head: Box::new(WorkspaceLayout::Pane { pane: cal_pane }),
                tail: Box::new(WorkspaceLayout::Pane { pane: news_pane }),
            }),
        }),
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Macro & Intel"),
            layout,
        }],
    };

    let server_slot: Arc<std::sync::Mutex<Option<Arc<FakeKytrixServer>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let server_init = Arc::clone(&server_slot);
    let mut harness = WidgetTestHarness::for_workspace(
        build_registry().expect("registry"),
        doc,
        LogicalSize::new(px(1440.0), px(900.0)),
        HeadlessBackend::WgpuAuto,
        move |rt, services, host| {
            let server = Arc::new(FakeKytrixServer::spawn_on(rt, build_intel_state()));
            let (connector, user_id) =
                KytrixServiceConnector::spawn_for_test_server(rt, server.url.clone());
            services.insert(Arc::new(connector));
            services.insert(Arc::new(NewsSoundPlayerHandle::new(SilentPlayer)));
            host.account.set(Some(user_id));
            *server_init.lock().expect("slot") = Some(server);
        },
    );

    let server = server_slot.lock().expect("slot").clone().expect("server");
    harness.pump_frames(6, 16.6);
    push_intel_streams(&server);

    harness.pump_until(Duration::from_secs(5), |h| {
        let joined = h.visible_texts().join(" ");
        joined.contains("DEFCON")
            && joined.contains("72")
            && joined.contains("FOMC")
            && joined.contains("IBIT")
            && joined.contains("Federal Reserve")
    });
    harness.pump_frames(6, 16.6);
    harness.save_png(out_dir.join("widgets_intel_dark.png"));

    harness.set_appearance(Appearance::Light);
    harness.pump_frames(6, 16.6);
    harness.save_png(out_dir.join("widgets_intel_light.png"));
}

fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&out_dir).expect("create output dir");
    render_market_page(&out_dir);
    render_intel_page(&out_dir);
    println!(
        "Rendered 8 Vulkan showcase PNGs (incl. Gallery & Container Transform) into {}",
        out_dir.display()
    );
}
