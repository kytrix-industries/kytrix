use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{
        CalendarDate, CalendarEvent, CalendarImportance, CryptoEtfSnapshot,
        EconomicCalendarSnapshot, EtfAsset, EtfAssetTable, EtfFlowRow, FearAndGreedPoint,
        FearAndGreedSnapshot, NewsEvent, NewsItem, NewsKind, NewsSource,
        PentagonPizzaIndexSnapshot, ShippingArea, ShippingPosition, ShippingShip, ShippingUpdate,
    },
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MediaStore},
};
use market_model::{
    instrument::{
        Instrument, InstrumentSelection, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::{
        Adjustment, Candle, MarketTrade, OpenInterestPoint, OrderBookLevel, OrderBookSnapshot,
        Ticker, TimeFrame, TradeSide,
    },
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource},
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, ScopeDescriptor, VenueId,
        VenueRoute,
    },
};
use smol_str::{SmolStr, format_smolstr};
use time::{Date, Month};
use ui::{
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use widget::{
    headless::harness::WidgetHarness,
    instrument_tabs::{DefaultTabConfig, InstrumentTabEntry, InstrumentTabsConfig},
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
};
use widget_candlestick::config::{CandlestickIndicatorConfig, CandlestickTabConfig};
use widget_news::sound::{NewsSoundPlayer, NewsSoundPlayerHandle};
use widget_registry::catalogue::build_registry;
use widget_volume_heatmap::config::VolumeHeatmapConfig;
use widget_watchlist::config::WatchlistConfig;

struct SilentPlayer;

impl NewsSoundPlayer for SilentPlayer {
    fn play(&self) {}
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

fn make_perp_listing(route: &VenueRoute, base: &str) -> ListingInfo {
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: format_smolstr!("{base}USDT"),
        price_tick: dec("0.10"),
        qty_step: dec("0.001"),
        contract_size: Some(dec("1")),
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: perp_caps(),
    }
}

fn make_spot_listing(route: &VenueRoute, base: &str) -> ListingInfo {
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: format_smolstr!("{base}USDT"),
        price_tick: dec("0.01"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: spot_caps(),
    }
}

fn build_candles() -> Vec<Candle> {
    let mut out = Vec::with_capacity(96);
    let mut price = 94_200.0_f64;
    let start_ms = 1_773_800_000_000_i64;
    for i in 0..96_i64 {
        let wave = ((i as f64) * 0.24).sin() * 210.0 + ((i as f64) * 0.09).cos() * 140.0;
        let drift = if i < 36 {
            24.0
        } else if i < 62 {
            -18.0
        } else {
            42.0
        };
        let open = price;
        let close = (open + drift + wave * 0.35).max(91_000.0);
        let high = open.max(close) + 120.0 + ((i * 37) % 190) as f64;
        let low = open.min(close) - 110.0 - ((i * 29) % 170) as f64;
        let vol = 42.0 + ((i * 19) % 95) as f64 + (close - open).abs() * 0.14;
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
            is_closed: i < 95,
        });
    }
    out
}

fn build_order_book(listing: &ListingKey) -> OrderBookSnapshot {
    let mid = 96_842.0_f64;
    let mut bids = Vec::with_capacity(28);
    let mut asks = Vec::with_capacity(28);
    for i in 0..28 {
        let bp = format!("{:.1}", mid - 0.5 - (i as f64) * 0.6);
        let bq = format!("{:.3}", 1.85 + ((i * 7 + 3) % 19) as f64 * 0.62);
        let ap = format!("{:.1}", mid + 0.5 + (i as f64) * 0.6);
        let aq = format!("{:.3}", 1.62 + ((i * 11 + 5) % 17) as f64 * 0.58);
        bids.push(OrderBookLevel {
            price: dec(&bp),
            quantity: dec(&bq),
        });
        asks.push(OrderBookLevel {
            price: dec(&ap),
            quantity: dec(&aq),
        });
    }
    OrderBookSnapshot {
        listing: listing.clone(),
        sequence: 90_001,
        timestamp: ts(1_773_900_000_000),
        bids,
        asks,
    }
}

fn build_trades() -> Vec<MarketTrade> {
    let mut out = Vec::with_capacity(32);
    let base_ms = 1_773_900_000_000_i64;
    for i in 0..32_u64 {
        let is_buy = (i % 3) != 1;
        let p = 96_840.0 + ((i % 9) as f64 - 4.0) * 0.9;
        let q = 0.08 + ((i * 13) % 23) as f64 * 0.17;
        out.push(MarketTrade {
            id: 500_000 + i,
            timestamp: ts(base_ms - (32 - i as i64) * 1_450),
            side: if is_buy {
                TradeSide::Buy
            } else {
                TradeSide::Sell
            },
            price: dec(&format!("{p:.1}")),
            quantity: dec(&format!("{q:.3}")),
        });
    }
    out
}

fn build_open_interest() -> Vec<OpenInterestPoint> {
    let mut out = Vec::with_capacity(30);
    let start_ms = 1_773_800_000_000_i64;
    for i in 0..30_i64 {
        let qty = 84_500.0 + (i as f64) * 380.0 + ((i as f64) * 0.45).sin() * 1_400.0;
        let notional = qty * 96_400.0;
        out.push(OpenInterestPoint {
            timestamp: ts(start_ms + i * 3_600_000),
            quantity: dec(&format!("{qty:.2}")),
            notional: Some(dec(&format!("{notional:.0}"))),
        });
    }
    out
}

fn render_market_page(out_dir: &Path) {
    let spot_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let perp_route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);

    let btc_perp = make_perp_listing(&perp_route, "BTC");
    let eth_perp = make_perp_listing(&perp_route, "ETH");
    let btc_perp_key = btc_perp.key.clone();
    let eth_perp_key = eth_perp.key.clone();

    let spot_specs = [
        ("BTC", "94120.0", "96842.5", "2490000000"),
        ("ETH", "3320.0", "3488.2", "1840000000"),
        ("SOL", "184.5", "196.4", "920000000"),
        ("BNB", "612.0", "638.9", "610000000"),
        ("XRP", "2.48", "2.39", "540000000"),
        ("DOGE", "0.242", "0.261", "480000000"),
        ("AVAX", "38.2", "41.8", "340000000"),
        ("LINK", "19.8", "18.9", "285000000"),
        ("SUI", "3.42", "3.81", "260000000"),
        ("ADA", "0.84", "0.81", "230000000"),
        ("ARB", "0.94", "1.02", "190000000"),
        ("OP", "1.88", "1.82", "165000000"),
    ];

    let mut all_listings = vec![btc_perp, eth_perp];
    let mut spot_tickers = Vec::with_capacity(spot_specs.len());
    let mut watch_keys = Vec::with_capacity(6);

    for (idx, (base, open, close, vol)) in spot_specs.iter().enumerate() {
        let info = make_spot_listing(&spot_route, base);
        let key = info.key.clone();
        if idx < 6 {
            watch_keys.push(key.clone());
        }
        all_listings.push(info);
        let open_p = dec(open);
        let close_p = dec(close);
        let (low_p, high_p) = if open_p <= close_p {
            (open_p, close_p)
        } else {
            (close_p, open_p)
        };
        spot_tickers.push(Ticker {
            listing: key,
            timestamp: ts(1_773_900_000_000),
            monotonic_id: Some(100),
            open: open_p,
            high: Some(high_p),
            low: Some(low_p),
            last: close_p,
            volume: dec("1000"),
            quote_volume: Some(dec(vol)),
            mark_price: None,
            index_price: None,
        });
    }

    let btc_sel = InstrumentSelection::new(btc_perp_key.clone());
    let eth_sel = InstrumentSelection::new(eth_perp_key);
    let fg1 = FollowGroup::new(1);

    let candle_cfg = CandlestickTabConfig {
        indicator: CandlestickIndicatorConfig::default(),
        ..CandlestickTabConfig::default()
    };
    let candle_tabs = InstrumentTabsConfig::from_tabs(
        vec![
            InstrumentTabEntry {
                id: TabId::generate(),
                selection: Some(btc_sel.clone()),
                pinned: true,
                config: candle_cfg,
            },
            InstrumentTabEntry {
                id: TabId::generate(),
                selection: Some(eth_sel),
                pinned: true,
                config: CandlestickTabConfig::default(),
            },
        ],
        0,
    );
    let candle_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.candlestick"),
            config: Some(VersionedWidgetConfig::encode(&candle_tabs).expect("cfg")),
        },
        follow_group: fg1,
    };
    let single_btc_tabs = InstrumentTabsConfig::<DefaultTabConfig>::single(btc_sel);
    let single_btc_cfg = VersionedWidgetConfig::encode(&single_btc_tabs).expect("tabs cfg");
    let oi_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.open_interest"),
            config: Some(single_btc_cfg.clone()),
        },
        follow_group: fg1,
    };
    let heatmap_cfg = VolumeHeatmapConfig {
        venues: vec![VenueId::Binance],
    };
    let heatmap_pane = PaneSpec::widget(
        "kytrix.volume_heatmap",
        Some(VersionedWidgetConfig::encode(&heatmap_cfg).expect("heatmap cfg")),
    );
    let ob_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.order_book"),
            config: Some(single_btc_cfg.clone()),
        },
        follow_group: fg1,
    };
    let trade_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.market_trades"),
            config: Some(single_btc_cfg),
        },
        follow_group: fg1,
    };
    let watch_cfg = WatchlistConfig::from_entries(watch_keys);
    let watch_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.watchlist"),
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
        widget_defaults: Default::default(),
    };

    let hub = Arc::new(InMemoryMarketHub::new());
    hub.set_catalog(
        vec![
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
        ],
        all_listings,
    );
    {
        let mut st = hub.state.write();
        st.timeframes.insert(
            perp_route.clone(),
            vec![
                TimeFrame::Minute1,
                TimeFrame::Minute5,
                TimeFrame::Minute15,
                TimeFrame::Hour1,
                TimeFrame::Hour4,
                TimeFrame::Day1,
            ],
        );
        st.adjustments
            .insert(perp_route.clone(), vec![Adjustment::None]);
        st.order_book_depths.insert(perp_route, 100);
        st.candles.insert(btc_perp_key.clone(), Ok(build_candles()));
        st.order_books
            .insert(btc_perp_key.clone(), Ok(build_order_book(&btc_perp_key)));
        st.trades.insert(btc_perp_key.clone(), Ok(build_trades()));
        st.open_interest
            .insert(btc_perp_key, Ok(build_open_interest()));
        for ticker in &spot_tickers {
            st.tickers
                .insert(ticker.listing.clone(), Ok(ticker.clone()));
        }
        st.all_tickers.insert(spot_route, Ok(spot_tickers));
    }

    let hub_init = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        build_registry().expect("registry"),
        doc,
        LogicalSize::new(px(1440.0), px(900.0)),
        HeadlessBackend::Auto,
        move |_rt, services, host| {
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_init) as Arc<dyn CatalogReader>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&hub_init) as Arc<dyn MarketDataSource>);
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

    harness.set_language(Locale::ZhCn);
    harness.pump_frames(4, 16.6);
    {
        let (window, reactive) = harness
            .headless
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

    harness.set_language(Locale::En);
    harness.pump_frames(4, 16.6);

    {
        let (window, reactive) = harness
            .headless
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

fn configure_intel_hub(hub: &InMemoryKytrixHub) {
    let mut rows = Vec::with_capacity(38);
    let start = Date::from_calendar_date(2026, Month::February, 10)
        .expect("date")
        .to_julian_day();
    for i in 0..38_i32 {
        let d = Date::from_julian_day(start + i).expect("day");
        let (ibit, fbtc) = if i % 4 == 0 {
            (-84.2, -36.5)
        } else if i % 5 == 0 {
            (312.6, 148.4)
        } else {
            (95.0 + (i as f64) * 4.5, 38.0 + ((i * 7) % 45) as f64)
        };
        rows.push(EtfFlowRow {
            date: CalendarDate {
                year: d.year() as i16,
                month: d.month() as u8,
                day: d.day(),
            },
            values: vec![Some(ibit), Some(fbtc)],
            total: Some(ibit + fbtc),
        });
    }

    let cal_events = vec![
        CalendarEvent {
            date: CalendarDate {
                year: 2026,
                month: 3,
                day: 19,
            },
            seconds_of_day: Some(12 * 3600 + 30 * 60),
            country_code: SmolStr::new_static("US"),
            name: SmolStr::new_static("Initial Jobless Claims"),
            importance: CalendarImportance::High,
            reference: Some(SmolStr::new_static("W/E Mar 14")),
            actual: Some(SmolStr::new_static("215K")),
            forecast: Some(SmolStr::new_static("220K")),
            previous: Some(SmolStr::new_static("222K")),
        },
        CalendarEvent {
            date: CalendarDate {
                year: 2026,
                month: 3,
                day: 19,
            },
            seconds_of_day: Some(14 * 3600),
            country_code: SmolStr::new_static("US"),
            name: SmolStr::new_static("Philadelphia Fed Manufacturing Index"),
            importance: CalendarImportance::Medium,
            reference: Some(SmolStr::new_static("Mar")),
            actual: Some(SmolStr::new_static("12.5")),
            forecast: Some(SmolStr::new_static("8.5")),
            previous: Some(SmolStr::new_static("18.1")),
        },
        CalendarEvent {
            date: CalendarDate {
                year: 2026,
                month: 3,
                day: 19,
            },
            seconds_of_day: Some(18 * 3600),
            country_code: SmolStr::new_static("US"),
            name: SmolStr::new_static("FOMC Rate Decision"),
            importance: CalendarImportance::High,
            reference: Some(SmolStr::new_static("Q1")),
            actual: Some(SmolStr::new_static("4.50%")),
            forecast: Some(SmolStr::new_static("4.50%")),
            previous: Some(SmolStr::new_static("4.50%")),
        },
        CalendarEvent {
            date: CalendarDate {
                year: 2026,
                month: 3,
                day: 20,
            },
            seconds_of_day: Some(7 * 3600),
            country_code: SmolStr::new_static("UK"),
            name: SmolStr::new_static("Retail Sales YoY"),
            importance: CalendarImportance::Medium,
            reference: Some(SmolStr::new_static("Feb")),
            actual: None,
            forecast: Some(SmolStr::new_static("0.5%")),
            previous: Some(SmolStr::new_static("1.0%")),
        },
        CalendarEvent {
            date: CalendarDate {
                year: 2026,
                month: 3,
                day: 20,
            },
            seconds_of_day: Some(10 * 3600),
            country_code: SmolStr::new_static("EU"),
            name: SmolStr::new_static("Eurozone CPI Final YoY"),
            importance: CalendarImportance::High,
            reference: Some(SmolStr::new_static("Feb")),
            actual: None,
            forecast: Some(SmolStr::new_static("2.3%")),
            previous: Some(SmolStr::new_static("2.3%")),
        },
    ];

    let mut st = hub.state.write();
    st.etf = Ok(Some(CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: EtfAsset::Btc,
            tickers: vec![SmolStr::new_static("IBIT"), SmolStr::new_static("FBTC")],
            rows,
        }],
        updated_at_ms: ts(1_773_900_000_000),
    }));
    st.fear_and_greed = Ok(Some(FearAndGreedSnapshot {
        current: 72,
        yesterday: Some(FearAndGreedPoint {
            date: CalendarDate {
                year: 2026,
                month: 3,
                day: 18,
            },
            score: 68,
        }),
        last_week: Some(FearAndGreedPoint {
            date: CalendarDate {
                year: 2026,
                month: 3,
                day: 12,
            },
            score: 61,
        }),
        last_month: Some(FearAndGreedPoint {
            date: CalendarDate {
                year: 2026,
                month: 2,
                day: 19,
            },
            score: 54,
        }),
        last_year: Some(FearAndGreedPoint {
            date: CalendarDate {
                year: 2025,
                month: 3,
                day: 19,
            },
            score: 48,
        }),
        yearly_high: Some(FearAndGreedPoint {
            date: CalendarDate {
                year: 2026,
                month: 1,
                day: 18,
            },
            score: 84,
        }),
        yearly_low: Some(FearAndGreedPoint {
            date: CalendarDate {
                year: 2025,
                month: 9,
                day: 7,
            },
            score: 26,
        }),
        updated_at_ms: ts(1_773_900_000_000),
    }));
    st.pizza = Ok(Some(PentagonPizzaIndexSnapshot {
        defcon_level: 3,
        observed_at_ms: ts(1_773_899_400_000),
        updated_at_ms: ts(1_773_900_000_000),
    }));
    st.calendar = Ok(Some(EconomicCalendarSnapshot {
        events: cal_events,
        updated_at_ms: ts(1_773_900_000_000),
    }));
}

fn push_intel_streams(hub: &InMemoryKytrixHub) {
    let ships = vec![
        ShippingShip {
            mmsi: 477_111_001,
            name: SmolStr::new_static("PACIFIC MERIDIAN"),
            ship_type: 80,
            flag: Some(SmolStr::new_static("HK")),
            destination: Some(SmolStr::new_static("FUJAIRAH")),
            imo: Some(9_801_111),
            callsign: Some(SmolStr::new_static("VRAA1")),
            length_m: Some(330),
            width_m: Some(60),
            static_updated_at_ms: ts(1_773_900_000_000),
        },
        ShippingShip {
            mmsi: 636_222_109,
            name: SmolStr::new_static("HORMUZ VANGUARD"),
            ship_type: 81,
            flag: Some(SmolStr::new_static("LR")),
            destination: Some(SmolStr::new_static("SINGAPORE")),
            imo: Some(9_802_222),
            callsign: Some(SmolStr::new_static("A8BB2")),
            length_m: Some(330),
            width_m: Some(60),
            static_updated_at_ms: ts(1_773_900_000_000),
        },
        ShippingShip {
            mmsi: 219_555_014,
            name: SmolStr::new_static("NORDIC TRADER"),
            ship_type: 70,
            flag: Some(SmolStr::new_static("DK")),
            destination: Some(SmolStr::new_static("JEBEL ALI")),
            imo: Some(9_803_333),
            callsign: Some(SmolStr::new_static("OZCC3")),
            length_m: Some(230),
            width_m: Some(36),
            static_updated_at_ms: ts(1_773_900_000_000),
        },
        ShippingShip {
            mmsi: 538_901_332,
            name: SmolStr::new_static("ARABIAN CREST"),
            ship_type: 82,
            flag: Some(SmolStr::new_static("MH")),
            destination: Some(SmolStr::new_static("RAS TANURA")),
            imo: Some(9_804_444),
            callsign: Some(SmolStr::new_static("V7DD4")),
            length_m: Some(275),
            width_m: Some(48),
            static_updated_at_ms: ts(1_773_900_000_000),
        },
        ShippingShip {
            mmsi: 353_412_777,
            name: SmolStr::new_static("GULF EXPRESS"),
            ship_type: 71,
            flag: Some(SmolStr::new_static("PA")),
            destination: Some(SmolStr::new_static("MUMBAI")),
            imo: Some(9_805_555),
            callsign: Some(SmolStr::new_static("3FEE5")),
            length_m: Some(210),
            width_m: Some(32),
            static_updated_at_ms: ts(1_773_900_000_000),
        },
    ];
    let positions = vec![
        ShippingPosition {
            mmsi: 477_111_001,
            lat_microdeg: 26_420_000,
            lon_microdeg: 56_420_000,
            heading: Some(64),
            updated_at_ms: ts(1_773_900_000_000),
        },
        ShippingPosition {
            mmsi: 636_222_109,
            lat_microdeg: 26_120_000,
            lon_microdeg: 56_850_000,
            heading: Some(132),
            updated_at_ms: ts(1_773_900_000_000),
        },
        ShippingPosition {
            mmsi: 219_555_014,
            lat_microdeg: 26_610_000,
            lon_microdeg: 56_180_000,
            heading: Some(258),
            updated_at_ms: ts(1_773_900_000_000),
        },
        ShippingPosition {
            mmsi: 538_901_332,
            lat_microdeg: 25_940_000,
            lon_microdeg: 55_620_000,
            heading: None,
            updated_at_ms: ts(1_773_900_000_000),
        },
        ShippingPosition {
            mmsi: 353_412_777,
            lat_microdeg: 25_680_000,
            lon_microdeg: 57_120_000,
            heading: Some(315),
            updated_at_ms: ts(1_773_900_000_000),
        },
    ];
    let update = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 1,
        base_seq: 0,
        keyframe: true,
        ships,
        positions,
        removed: Vec::new(),
        timestamp_ms: ts(1_773_900_000_000),
    };
    let news_items = vec![
        NewsItem {
            id: SmolStr::new_static("intel-news-1"),
            kind: NewsKind::Crypto,
            source: NewsSource::Telegram,
            channel: Some(SmolStr::new_static("theblockbeats")),
            title: Some(SmolStr::new_static(
                "Spot Bitcoin ETFs record $461M single-day net inflow",
            )),
            content: SmolStr::new_static(
                "Institutional demand accelerates across IBIT and FBTC as BTC breaks above $96,800.",
            ),
            url: None,
            published_at_ms: ts(1_773_899_900_000),
        },
        NewsItem {
            id: SmolStr::new_static("intel-news-2"),
            kind: NewsKind::Political,
            source: NewsSource::FinancialJuice,
            channel: None,
            title: Some(SmolStr::new_static(
                "Strait of Hormuz maritime transit advisory updated",
            )),
            content: SmolStr::new_static(
                "Commercial tanker traffic remains steady across eastbound and westbound lanes.",
            ),
            url: None,
            published_at_ms: ts(1_773_899_600_000),
        },
        NewsItem {
            id: SmolStr::new_static("intel-news-3"),
            kind: NewsKind::General,
            source: NewsSource::FinancialJuice,
            channel: None,
            title: Some(SmolStr::new_static(
                "Federal Reserve holds policy rate steady ahead of Q2",
            )),
            content: SmolStr::new_static(
                "Updated projections keep two rate adjustments on the table for the second half.",
            ),
            url: None,
            published_at_ms: ts(1_773_899_200_000),
        },
    ];

    let st = hub.state.read();
    if let Ok(Some(etf)) = &st.etf {
        for producer in &st.etf_producers {
            let _ = producer.try_push(etf.clone());
        }
    }
    if let Ok(Some(cal)) = &st.calendar {
        for producer in &st.calendar_producers {
            let _ = producer.try_push(cal.clone());
        }
    }
    if let Ok(Some(fg)) = &st.fear_and_greed {
        for producer in &st.fear_and_greed_producers {
            let _ = producer.try_push(*fg);
        }
    }
    if let Ok(Some(pizza)) = &st.pizza {
        for producer in &st.pizza_producers {
            let _ = producer.try_push(*pizza);
        }
    }
    for producer in &st.shipping_producers {
        let _ = producer.try_push(update.clone());
    }
    let news_snapshot = NewsEvent::Snapshot(news_items);
    for producer in &st.news_producers {
        let _ = producer.try_push(news_snapshot.clone());
    }
}

fn render_intel_page(out_dir: &Path) {
    let map_pane = PaneSpec::widget("kytrix.shipping_chokepoints", None);
    let etf_pane = PaneSpec::widget("kytrix.crypto_etf", None);
    let fg_pane = PaneSpec::widget("kytrix.fear_and_greed", None);
    let pizza_pane = PaneSpec::widget("kytrix.pentagon_pizza_index", None);
    let cal_pane = PaneSpec::widget("kytrix.economic_calendar", None);
    let news_pane = PaneSpec::widget("kytrix.news", None);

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
        widget_defaults: Default::default(),
    };

    let hub = Arc::new(InMemoryKytrixHub::new());
    configure_intel_hub(&hub);
    let hub_init = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        build_registry().expect("registry"),
        doc,
        LogicalSize::new(px(1440.0), px(900.0)),
        HeadlessBackend::Auto,
        move |_rt, services, host| {
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&hub_init) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MediaStore>(Arc::clone(&hub_init) as Arc<dyn MediaStore>);
            services.insert(Arc::new(NewsSoundPlayerHandle::new(SilentPlayer)));
            host.account
                .set(Some(SmolStr::new_static("showcase-user-1")));
        },
    );

    harness.pump_frames(6, 16.6);
    push_intel_streams(&hub);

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
        "Rendered 4 Vulkan showcase PNGs (incl. Gallery & Container Transform) into {}",
        out_dir.display()
    );
}
