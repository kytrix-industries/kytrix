use std::{collections::HashSet, future::Future, sync::Arc};

use data_core::{
    address::EvmAddress,
    decimal::Decimal,
    error::LocalizedError,
    stream::{PushOutcome, StreamCloseReason, StreamEvent, StreamState},
    time::UnixMillis,
};
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidFillDirection, HyperliquidHistoricalOrder,
        HyperliquidLedgerEvent, HyperliquidOpenOrder, HyperliquidOrderKind,
        HyperliquidPerpetualPosition, HyperliquidPerpetualState, HyperliquidSpotBalance,
        HyperliquidSpotPair, HyperliquidSpotState, HyperliquidTransferDirection,
        HyperliquidUserFill, HyperliquidWalletUpdate,
    },
    instrument::{
        CatalogSnapshot, ContractDate, Instrument, InstrumentKind, InstrumentSelection,
        ListingInfo, ListingKey, ListingStatus, OptionKind, QuantityKind,
    },
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookLevel, OrderBookSnapshot, OrderBookUpdate, PositionSide,
        StatisticsTimeFrame, StatsQuery, TakerVolumePoint, Ticker, TimeFrame, TradeSide,
    },
    memory::{InMemoryMarketHub, InMemoryMarketState},
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventDetail, PredictionEventRef,
        PredictionEventsPage, PredictionEventsQuery, PredictionLeg, PredictionLegRef,
        PredictionMarket, PredictionMarketRef, PredictionOptionSummary, PredictionOrderBook,
        PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange, PredictionSeries,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US, OKX_SPOT, OKX_SWAP, POLYMARKET_PREDICT,
        ScopeDescriptor, VenueId, VenueMask, VenueRoute, VenueScope, supported_venues,
        venue_descriptor, venue_requires_credentials, venues_supporting,
    },
};

const ALL_CAPABILITIES: [CapabilityId; 14] = [
    CapabilityId::Candlesticks,
    CapabilityId::OrderBook,
    CapabilityId::MarketTrade,
    CapabilityId::ForceOrder,
    CapabilityId::Tickers,
    CapabilityId::AllTickers,
    CapabilityId::OpenInterest,
    CapabilityId::TopTraderAccountRatio,
    CapabilityId::TopTraderPositionRatio,
    CapabilityId::LongShortAccountRatio,
    CapabilityId::TakerVolume,
    CapabilityId::PredictionEvents,
    CapabilityId::PredictionOrderBook,
    CapabilityId::Wallet,
];

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(fut)
}

fn cap_set_from_mask(mask: u16) -> CapabilitySet {
    let mut set = CapabilitySet::EMPTY;
    for (idx, &cap) in ALL_CAPABILITIES.iter().enumerate() {
        if (mask & (1u16 << idx)) != 0 {
            set = set.with(cap);
        }
    }
    set
}

fn cap_intersect(a: CapabilitySet, b: CapabilitySet) -> CapabilitySet {
    let mut out = CapabilitySet::EMPTY;
    for cap in ALL_CAPABILITIES {
        if a.contains(cap) && b.contains(cap) {
            out = out.with(cap);
        }
    }
    out
}

fn cap_difference(a: CapabilitySet, b: CapabilitySet) -> CapabilitySet {
    let mut out = CapabilitySet::EMPTY;
    for cap in ALL_CAPABILITIES {
        if a.contains(cap) && !b.contains(cap) {
            out = out.with(cap);
        }
    }
    out
}

fn cap_is_subset(a: CapabilitySet, b: CapabilitySet) -> bool {
    ALL_CAPABILITIES
        .iter()
        .all(|&cap| !a.contains(cap) || b.contains(cap))
}

fn sample_listing(
    route: VenueRoute,
    instrument: Instrument,
    native_symbol: &'static str,
) -> ListingInfo {
    ListingInfo {
        key: instrument.listing_key(route),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new_static(native_symbol),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 4),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
    }
}

#[test]
fn venue_descriptors_routes_and_capabilities() {
    assert_eq!(supported_venues(), &VenueId::ALL);
    assert_eq!(VenueId::ALL.len(), 5);

    let mut venue_hashes = HashSet::new();
    for venue in VenueId::ALL {
        assert!(!venue.as_str().is_empty());
        assert!(venue.display_name_key().starts_with("venue."));
        let desc = venue_descriptor(venue);
        assert_eq!(desc.id, venue);
        assert!(!desc.scopes.is_empty());
        assert_eq!(
            venue_requires_credentials(venue),
            matches!(venue, VenueId::Longbridge)
        );
        let serialized = serde_json::to_string(&venue).unwrap();
        assert_eq!(serialized.trim_matches('"'), venue.as_str());
        assert_eq!(serde_json::from_str::<VenueId>(&serialized).unwrap(), venue);
        assert!(venue_hashes.insert(venue));
    }
    assert_eq!(venue_hashes.len(), 5);
    assert!(VenueId::Binance < VenueId::Okx);
    assert!(VenueId::Okx < VenueId::Hyperliquid);
    assert!(VenueId::Hyperliquid < VenueId::Longbridge);
    assert!(VenueId::Longbridge < VenueId::Polymarket);

    assert!(!venue_descriptor(VenueId::Polymarket).scopes[0].has_catalog);
    assert!(venue_descriptor(VenueId::Binance).scopes[0].has_catalog);
    assert_eq!(
        venues_supporting(CapabilityId::PredictionOrderBook),
        vec![VenueId::Polymarket]
    );
    assert_eq!(
        venues_supporting(CapabilityId::Wallet),
        vec![VenueId::Hyperliquid]
    );

    let mut cap_hashes = HashSet::new();
    for cap in ALL_CAPABILITIES {
        assert!(!venues_supporting(cap).is_empty());
        let single = CapabilitySet::bit(cap);
        assert!(!single.is_empty());
        assert!(single.contains(cap));
        let json = serde_json::to_string(&cap).unwrap();
        assert_eq!(serde_json::from_str::<CapabilityId>(&json).unwrap(), cap);
        assert!(cap_hashes.insert(cap));
    }
    assert_eq!(cap_hashes.len(), 14);
    assert!(CapabilityId::Candlesticks < CapabilityId::OrderBook);
    assert!(CapabilityId::OrderBook < CapabilityId::Wallet);

    assert_eq!(CapabilitySet::default(), CapabilitySet::EMPTY);
    assert!(CapabilitySet::EMPTY.is_empty());

    let scope = VenueScope::new("spot");
    let static_scope = VenueScope::new_static(BINANCE_SPOT);
    assert_eq!(scope, static_scope);
    assert_eq!(scope.as_str(), "spot");
    assert_eq!(
        serde_json::from_str::<VenueScope>(&serde_json::to_string(&scope).unwrap()).unwrap(),
        scope
    );

    let route = VenueRoute::new(VenueId::Binance, "spot");
    let static_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    assert_eq!(route, static_route);
    assert_eq!(
        serde_json::from_str::<VenueRoute>(&serde_json::to_string(&route).unwrap()).unwrap(),
        route
    );
    assert!(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT)
            < VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP)
    );

    let descriptor = ScopeDescriptor {
        route,
        capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
        has_catalog: true,
    };
    assert!(descriptor.has_catalog);
    assert!(descriptor.capabilities.contains(CapabilityId::Candlesticks));
}

proptest! {
    #[test]
    fn capability_set_bitmap_algebraic_laws(
        mask_a in 0u16..(1u16 << 14),
        mask_b in 0u16..(1u16 << 14),
        mask_c in 0u16..(1u16 << 14),
        cap_idx_1 in 0usize..14,
        cap_idx_2 in 0usize..14,
    ) {
        let a = cap_set_from_mask(mask_a);
        let b = cap_set_from_mask(mask_b);
        let c = cap_set_from_mask(mask_c);
        let cap1 = ALL_CAPABILITIES[cap_idx_1];
        let cap2 = ALL_CAPABILITIES[cap_idx_2];

        prop_assert_eq!(a.is_empty(), mask_a == 0);
        prop_assert_eq!(a.union(CapabilitySet::EMPTY), a);
        prop_assert_eq!(CapabilitySet::EMPTY.union(a), a);
        prop_assert_eq!(a.union(a), a);
        prop_assert_eq!(a.union(b), b.union(a));
        prop_assert_eq!(a.union(b).union(c), a.union(b.union(c)));

        prop_assert_eq!(a.with(cap1), a.union(CapabilitySet::bit(cap1)));
        prop_assert_eq!(a.with(cap1).with(cap1), a.with(cap1));
        prop_assert_eq!(a.with(cap1).with(cap2), a.with(cap2).with(cap1));

        for &cap in &ALL_CAPABILITIES {
            prop_assert_eq!(a.union(b).contains(cap), a.contains(cap) || b.contains(cap));
        }

        let inter = cap_intersect(a, b);
        let diff = cap_difference(a, b);
        prop_assert_eq!(inter, cap_intersect(b, a));
        prop_assert_eq!(cap_is_subset(a, b), a.union(b) == b);
        prop_assert!(cap_is_subset(a, a.union(b)));
        prop_assert!(cap_is_subset(inter, a));
        prop_assert!(cap_is_subset(inter, b));
        prop_assert_eq!(diff.union(inter), a);
        prop_assert!(cap_intersect(diff, b).is_empty());
    }

    #[test]
    fn contract_date_bounds_and_formatting(
        year in 1990u16..=2099,
        month in 1u8..=12,
        day in 1u8..=31,
    ) {
        let date = ContractDate::new(year, month, day).unwrap();
        let formatted = date.format_yymmdd();
        prop_assert_eq!(formatted.len(), 6);
        let expected = format!("{:02}{:02}{:02}", year % 100, month, day);
        prop_assert_eq!(formatted.as_str(), expected);
    }

    #[test]
    fn catalog_snapshot_index_and_route_partition(
        symbols in prop::collection::hash_set("[A-Z]{2,5}", 1..12),
    ) {
        let spot_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
        let mut listings = Vec::new();
        for (i, base) in symbols.iter().enumerate() {
            let route = if i % 2 == 0 {
                spot_route.clone()
            } else {
                okx_route.clone()
            };
            let inst = Instrument::Spot {
                base: SmolStr::new(base),
                quote: SmolStr::new_static("USDT"),
                disambiguator: None,
            };
            listings.push(sample_listing(route, inst, "NATIVE"));
        }
        let snap = CatalogSnapshot::new(
            7,
            vec![
                ScopeDescriptor {
                    route: spot_route.clone(),
                    capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
                    has_catalog: true,
                },
            ],
            listings.clone(),
        );
        prop_assert_eq!(snap.generation(), 7);
        prop_assert_eq!(snap.listings().len(), listings.len());
        for item in &listings {
            prop_assert_eq!(snap.get(&item.key), Some(item));
        }
        let binance_count = snap.listings_for_route(&spot_route).count();
        let okx_count = snap.listings_for_route(&okx_route).count();
        prop_assert_eq!(binance_count + okx_count, listings.len());
        prop_assert!(snap.is_route_loaded(&spot_route));
        prop_assert!(!snap.is_route_loaded(&okx_route));
    }
}

#[test]
fn instrument_kinds_contract_dates_and_unified_symbols() {
    let mut kinds = HashSet::new();
    for kind in [
        InstrumentKind::Spot,
        InstrumentKind::Perpetual,
        InstrumentKind::Future,
        InstrumentKind::Option,
        InstrumentKind::Outcome,
    ] {
        assert_eq!(
            kind.is_derivative(),
            matches!(
                kind,
                InstrumentKind::Perpetual | InstrumentKind::Future | InstrumentKind::Option
            )
        );
        let json = serde_json::to_string(&kind).unwrap();
        assert_eq!(serde_json::from_str::<InstrumentKind>(&json).unwrap(), kind);
        assert!(kinds.insert(kind));
    }
    assert_eq!(kinds.len(), 5);
    assert!(InstrumentKind::Spot < InstrumentKind::Perpetual);
    assert!(InstrumentKind::Perpetual < InstrumentKind::Outcome);

    let mut statuses = HashSet::new();
    for status in [
        ListingStatus::Trading,
        ListingStatus::Scheduled,
        ListingStatus::Halted,
        ListingStatus::Expired,
        ListingStatus::Settled,
    ] {
        assert_eq!(
            status.is_terminal(),
            matches!(status, ListingStatus::Expired | ListingStatus::Settled)
        );
        let json = serde_json::to_string(&status).unwrap();
        assert_eq!(
            serde_json::from_str::<ListingStatus>(&json).unwrap(),
            status
        );
        assert!(statuses.insert(status));
    }
    assert_eq!(statuses.len(), 5);

    let mut qty_kinds = HashSet::new();
    for qk in [
        QuantityKind::BaseUnits,
        QuantityKind::QuoteNotional,
        QuantityKind::Contracts,
        QuantityKind::OutcomeShares,
    ] {
        let json = serde_json::to_string(&qk).unwrap();
        assert_eq!(serde_json::from_str::<QuantityKind>(&json).unwrap(), qk);
        assert!(qty_kinds.insert(qk));
    }
    assert_eq!(qty_kinds.len(), 4);

    assert_eq!(ContractDate::new(2026, 0, 15), None);
    assert_eq!(ContractDate::new(2026, 13, 15), None);
    assert_eq!(ContractDate::new(2026, 6, 0), None);
    assert_eq!(ContractDate::new(2026, 6, 32), None);
    let d1 = ContractDate::new(2026, 12, 25).unwrap();
    let d2 = ContractDate::new(2000, 1, 5).unwrap();
    assert_eq!(d1.format_yymmdd(), "261225");
    assert_eq!(d2.format_yymmdd(), "000105");
    assert!(d2 < d1);

    assert_eq!(OptionKind::Call.code(), "C");
    assert_eq!(OptionKind::Put.code(), "P");
    assert!(OptionKind::Call < OptionKind::Put);

    let spot_plain = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let spot_brk = Instrument::Spot {
        base: SmolStr::new_static("BRK.B"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };
    let spot_disambiguated = Instrument::Spot {
        base: SmolStr::new_static("HYPE"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: Some(SmolStr::new_static("107")),
    };
    let perp_kpepe = Instrument::Perpetual {
        base: SmolStr::new_static("kPEPE"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
    };
    let perp_inverse = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
    };
    let future = Instrument::Future {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
        expiry: d1,
    };
    let option_call = Instrument::Option {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
        expiry: d1,
        strike: Decimal::new(10000000, 2),
        option_kind: OptionKind::Call,
    };
    let option_put = Instrument::Option {
        base: SmolStr::new_static("ETH"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
        expiry: ContractDate::new(2026, 3, 27).unwrap(),
        strike: Decimal::new(250050, 2),
        option_kind: OptionKind::Put,
    };
    let outcome_plain = Instrument::Outcome {
        title: SmolStr::new_static("BTC > 100k?"),
        side: SmolStr::new_static("Yes"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: None,
    };
    let outcome_disambiguated = Instrument::Outcome {
        title: SmolStr::new_static("BTC > 100k?"),
        side: SmolStr::new_static("Yes"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: Some(SmolStr::new_static("29103")),
    };

    assert_eq!(spot_plain.unified_symbol(), "BTC/USDT");
    assert_eq!(spot_brk.unified_symbol(), "BRK.B/USD");
    assert_eq!(spot_disambiguated.unified_symbol(), "HYPE/USDC#107");
    assert_eq!(perp_kpepe.unified_symbol(), "kPEPE/USDC:USDC");
    assert_eq!(perp_inverse.unified_symbol(), "BTC/USD:BTC");
    assert_eq!(future.unified_symbol(), "BTC/USDT:USDT-261225");
    assert_eq!(option_call.unified_symbol(), "BTC/USD:BTC-261225-100000-C");
    assert_eq!(option_put.unified_symbol(), "ETH/USDC:USDC-260327-2500.5-P");
    assert_eq!(outcome_plain.unified_symbol(), "BTC > 100k? (Yes)");
    assert_eq!(
        outcome_disambiguated.unified_symbol(),
        "BTC > 100k? (Yes)#29103"
    );

    assert_eq!(spot_plain.kind(), InstrumentKind::Spot);
    assert_eq!(perp_kpepe.kind(), InstrumentKind::Perpetual);
    assert_eq!(future.kind(), InstrumentKind::Future);
    assert_eq!(option_call.kind(), InstrumentKind::Option);
    assert_eq!(outcome_plain.kind(), InstrumentKind::Outcome);

    assert_eq!(spot_plain.base(), "BTC");
    assert_eq!(perp_kpepe.base(), "kPEPE");
    assert_eq!(future.base(), "BTC");
    assert_eq!(option_call.base(), "BTC");
    assert_eq!(outcome_plain.base(), "Yes");

    assert_eq!(spot_plain.quote(), "USDT");
    assert_eq!(perp_kpepe.quote(), "USDC");
    assert_eq!(future.quote(), "USDT");
    assert_eq!(option_call.quote(), "USD");
    assert_eq!(outcome_plain.quote(), "USDC");

    assert_eq!(spot_plain.settle(), None);
    assert_eq!(perp_kpepe.settle(), Some("USDC"));
    assert_eq!(future.settle(), Some("USDT"));
    assert_eq!(option_call.settle(), Some("BTC"));
    assert_eq!(outcome_plain.settle(), None);

    assert_eq!(spot_plain.expiry(), None);
    assert_eq!(perp_kpepe.expiry(), None);
    assert_eq!(future.expiry(), Some(d1));
    assert_eq!(option_call.expiry(), Some(d1));
    assert_eq!(outcome_plain.expiry(), None);

    assert_eq!(spot_plain.option_kind(), None);
    assert_eq!(perp_kpepe.option_kind(), None);
    assert_eq!(future.option_kind(), None);
    assert_eq!(option_call.option_kind(), Some(OptionKind::Call));
    assert_eq!(option_put.option_kind(), Some(OptionKind::Put));
    assert_eq!(outcome_plain.option_kind(), None);

    assert_eq!(spot_plain.strike(), None);
    assert_eq!(perp_kpepe.strike(), None);
    assert_eq!(future.strike(), None);
    assert_eq!(option_call.strike(), Some(Decimal::new(10000000, 2)));
    assert_eq!(outcome_plain.strike(), None);
}

#[test]
fn listing_info_and_catalog_snapshot_queries() {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let spot = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let key = spot.listing_key(route.clone());
    assert_eq!(key.symbol, "BTC/USDT");
    assert_eq!(
        serde_json::from_str::<ListingKey>(&serde_json::to_string(&key).unwrap()).unwrap(),
        key
    );

    let sel = InstrumentSelection::new(key.clone());
    assert_eq!(
        serde_json::from_str::<InstrumentSelection>(&serde_json::to_string(&sel).unwrap()).unwrap(),
        sel
    );

    let mut lb_listing = sample_listing(
        VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US),
        Instrument::Spot {
            base: SmolStr::new_static("AAPL"),
            quote: SmolStr::new_static("USD"),
            disambiguator: None,
        },
        "AAPL.US",
    );
    lb_listing.description = Some(SmolStr::new_static("Apple Inc. - Common Stock"));
    assert_eq!(
        lb_listing.description.as_deref(),
        Some("Apple Inc. - Common Stock")
    );

    let listings = [
        sample_listing(route.clone(), spot, "BTCUSDT"),
        sample_listing(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
            Instrument::Spot {
                base: SmolStr::new_static("HYPE"),
                quote: SmolStr::new_static("USDC"),
                disambiguator: Some(SmolStr::new_static("107")),
            },
            "@107",
        ),
        lb_listing,
        sample_listing(
            VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            Instrument::Perpetual {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDT"),
                settle: SmolStr::new_static("USDT"),
            },
            "BTCUSDT",
        ),
        sample_listing(
            VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            Instrument::Perpetual {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USD"),
                settle: SmolStr::new_static("BTC"),
            },
            "BTC-USD-SWAP",
        ),
        sample_listing(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            Instrument::Perpetual {
                base: SmolStr::new_static("kPEPE"),
                quote: SmolStr::new_static("USDC"),
                settle: SmolStr::new_static("USDC"),
            },
            "kPEPE",
        ),
        sample_listing(
            VenueRoute::new_static(VenueId::Okx, "futures"),
            Instrument::Future {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDT"),
                settle: SmolStr::new_static("USDT"),
                expiry: ContractDate::new(2026, 12, 25).unwrap(),
            },
            "BTC-USDT-261225",
        ),
        sample_listing(
            VenueRoute::new_static(VenueId::Okx, "option"),
            Instrument::Option {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USD"),
                settle: SmolStr::new_static("BTC"),
                expiry: ContractDate::new(2026, 12, 25).unwrap(),
                strike: Decimal::new(10000000, 2),
                option_kind: OptionKind::Call,
            },
            "BTC-USD-261225-100000-C",
        ),
        sample_listing(
            VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core"),
            Instrument::Outcome {
                title: SmolStr::new_static("BTC > 100k?"),
                side: SmolStr::new_static("Yes"),
                quote: SmolStr::new_static("USDC"),
                disambiguator: None,
            },
            "#291030",
        ),
    ];

    let expected_symbols = [
        "BTC/USDT",
        "HYPE/USDC#107",
        "AAPL/USD",
        "BTC/USDT:USDT",
        "BTC/USD:BTC",
        "kPEPE/USDC:USDC",
        "BTC/USDT:USDT-261225",
        "BTC/USD:BTC-261225-100000-C",
        "BTC > 100k? (Yes)",
    ];
    for (listing, expected) in listings.iter().zip(expected_symbols) {
        assert_eq!(listing.unified_symbol(), expected);
        assert_eq!(listing.key.symbol, expected);
        assert_eq!(listing.kind(), listing.instrument.kind());
        assert_eq!(listing.base(), listing.instrument.base());
        assert_eq!(listing.quote(), listing.instrument.quote());
        assert_eq!(listing.settle(), listing.instrument.settle());
        assert_eq!(listing.price_decimals(), 2);
        assert_eq!(listing.qty_decimals(), 4);
    }

    let empty_cat = CatalogSnapshot::default();
    assert_eq!(empty_cat.generation(), 0);
    assert!(!empty_cat.is_route_loaded(&route));
    let missing_key = ListingKey::new(route.clone(), "ETH/USDT");
    assert_eq!(empty_cat.get(&missing_key), None);

    let snap = CatalogSnapshot::new(
        2,
        vec![ScopeDescriptor {
            route: route.clone(),
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        listings.to_vec(),
    );
    assert_eq!(snap.generation(), 2);
    assert_eq!(snap.scopes().len(), 1);
    assert_eq!(snap.scope(&route).unwrap().route, route);
    assert!(snap.is_route_loaded(&route));
    assert_eq!(snap.listings().len(), 9);
    assert_eq!(snap.get(&key), Some(&listings[0]));
    assert_eq!(snap.get(&missing_key), None);
    assert_eq!(snap.listings_for_route(&route).count(), 1);
    assert_eq!(snap.filter(None, None, None).len(), 9);
    assert_eq!(
        snap.filter(
            Some(CapabilityId::Candlesticks),
            Some(InstrumentKind::Spot),
            Some(VenueId::Binance),
        )
        .len(),
        1
    );
    assert!(
        snap.filter(
            Some(CapabilityId::OrderBook),
            Some(InstrumentKind::Spot),
            Some(VenueId::Binance),
        )
        .is_empty()
    );
    assert_eq!(
        snap.filter(None, Some(InstrumentKind::Future), None).len(),
        1
    );
    assert_eq!(
        snap.filter(None, Some(InstrumentKind::Option), None).len(),
        1
    );
    assert_eq!(
        snap.filter(None, Some(InstrumentKind::Outcome), None).len(),
        1
    );
}

#[test]
fn market_timeframes_adjustments_and_structs() {
    let all_tfs = [
        (TimeFrame::Second1, "1s", Some(1_000)),
        (TimeFrame::Minute1, "1m", Some(60_000)),
        (TimeFrame::Minute2, "2m", Some(120_000)),
        (TimeFrame::Minute3, "3m", Some(180_000)),
        (TimeFrame::Minute5, "5m", Some(300_000)),
        (TimeFrame::Minute10, "10m", Some(600_000)),
        (TimeFrame::Minute15, "15m", Some(900_000)),
        (TimeFrame::Minute20, "20m", Some(1_200_000)),
        (TimeFrame::Minute30, "30m", Some(1_800_000)),
        (TimeFrame::Minute45, "45m", Some(2_700_000)),
        (TimeFrame::Hour1, "1h", Some(3_600_000)),
        (TimeFrame::Hour2, "2h", Some(7_200_000)),
        (TimeFrame::Hour3, "3h", Some(10_800_000)),
        (TimeFrame::Hour4, "4h", Some(14_400_000)),
        (TimeFrame::Hour6, "6h", Some(21_600_000)),
        (TimeFrame::Hour8, "8h", Some(28_800_000)),
        (TimeFrame::Hour12, "12h", Some(43_200_000)),
        (TimeFrame::Day1, "1d", Some(86_400_000)),
        (TimeFrame::Day2, "2d", Some(172_800_000)),
        (TimeFrame::Day3, "3d", Some(259_200_000)),
        (TimeFrame::Week1, "1w", Some(604_800_000)),
        (TimeFrame::Month1, "1M", None),
        (TimeFrame::Month3, "3M", None),
        (TimeFrame::Quarter1, "1Q", None),
        (TimeFrame::Year1, "1Y", None),
    ];
    assert_eq!(TimeFrame::default(), TimeFrame::Minute1);
    let mut tf_set = HashSet::new();
    for (tf, label, dur) in all_tfs {
        assert_eq!(tf.label(), label);
        assert_eq!(tf.duration_ms(), dur);
        let json = serde_json::to_string(&tf).unwrap();
        assert_eq!(json.trim_matches('"'), label);
        assert_eq!(serde_json::from_str::<TimeFrame>(&json).unwrap(), tf);
        assert!(tf_set.insert(tf));
    }
    assert_eq!(tf_set.len(), 25);
    assert!(TimeFrame::Second1 < TimeFrame::Minute1);
    assert!(TimeFrame::Week1 < TimeFrame::Year1);

    assert_eq!(Adjustment::default(), Adjustment::None);
    assert_eq!(Adjustment::None.label(), "None");
    assert_eq!(Adjustment::Forward.label(), "Forward");
    for adj in [Adjustment::None, Adjustment::Forward] {
        let json = serde_json::to_string(&adj).unwrap();
        assert_eq!(serde_json::from_str::<Adjustment>(&json).unwrap(), adj);
    }

    assert_eq!(StatisticsTimeFrame::default(), StatisticsTimeFrame::Minute5);
    let mut stf_set = HashSet::new();
    for stf in StatisticsTimeFrame::ALL {
        assert!(!stf.label().is_empty());
        let json = serde_json::to_string(&stf).unwrap();
        assert_eq!(json.trim_matches('"'), stf.label());
        assert_eq!(
            serde_json::from_str::<StatisticsTimeFrame>(&json).unwrap(),
            stf
        );
        assert!(stf_set.insert(stf));
    }
    assert_eq!(stf_set.len(), 9);
    assert!(StatisticsTimeFrame::Minute5 < StatisticsTimeFrame::Day1);

    for side in [TradeSide::Buy, TradeSide::Sell] {
        let json = serde_json::to_string(&side).unwrap();
        assert_eq!(serde_json::from_str::<TradeSide>(&json).unwrap(), side);
    }
    for ps in [PositionSide::Long, PositionSide::Short] {
        let json = serde_json::to_string(&ps).unwrap();
        assert_eq!(serde_json::from_str::<PositionSide>(&json).unwrap(), ps);
    }

    let key = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    );
    let lvl = OrderBookLevel {
        price: Decimal::ONE,
        quantity: Decimal::TWO,
    };
    let obs = OrderBookSnapshot {
        listing: key.clone(),
        sequence: 1,
        timestamp: UnixMillis::ZERO,
        bids: vec![lvl],
        asks: vec![lvl],
    };
    let obu = OrderBookUpdate {
        listing: key.clone(),
        is_snapshot: true,
        first_sequence: 1,
        last_sequence: 2,
        previous_sequence: Some(0),
        timestamp: UnixMillis::ZERO,
        bids: vec![lvl],
        asks: vec![lvl],
    };
    assert_eq!(obs.bids, obu.bids);

    let candle = Candle {
        open_time: UnixMillis::ZERO,
        open: Decimal::ONE,
        high: Decimal::TWO,
        low: Decimal::ONE,
        close: Decimal::TWO,
        volume: Decimal::TEN,
        quote_volume: Decimal::TEN,
        is_closed: true,
    };
    assert!(candle.is_closed);

    let trade = MarketTrade {
        id: 1,
        timestamp: UnixMillis::ZERO,
        side: TradeSide::Buy,
        price: Decimal::ONE,
        quantity: Decimal::ONE,
    };
    assert_eq!(trade.side, TradeSide::Buy);

    let fo = ForceOrder {
        listing: key.clone(),
        position_side: PositionSide::Long,
        price: Decimal::ONE,
        quantity: Decimal::ONE,
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(fo.position_side, PositionSide::Long);

    let tk = Ticker {
        listing: key.clone(),
        timestamp: UnixMillis::ZERO,
        monotonic_id: Some(1),
        open: Decimal::ONE,
        high: Some(Decimal::TWO),
        low: Some(Decimal::ONE),
        last: Decimal::TWO,
        volume: Decimal::TEN,
        quote_volume: Some(Decimal::TEN),
        mark_price: None,
        index_price: None,
    };
    assert_eq!(tk.monotonic_id, Some(1));

    let oi = OpenInterestPoint {
        timestamp: UnixMillis::ZERO,
        quantity: Decimal::ONE,
        notional: Some(Decimal::TWO),
    };
    let lsr = LongShortRatioPoint {
        timestamp: UnixMillis::ZERO,
        ratio: Decimal::ONE,
    };
    let tv = TakerVolumePoint {
        timestamp: UnixMillis::ZERO,
        buy_volume: Decimal::ONE,
        sell_volume: Decimal::TWO,
    };
    assert_eq!(oi.notional, Some(Decimal::TWO));
    assert_eq!(lsr.ratio, Decimal::ONE);
    assert_eq!(tv.sell_volume, Decimal::TWO);

    let cq = CandleQuery {
        listing: key.clone(),
        timeframe: TimeFrame::Minute1,
        adjustment: Adjustment::None,
        start: None,
        end: None,
        limit: 100,
    };
    let sq = StatsQuery {
        listing: key,
        timeframe: StatisticsTimeFrame::Minute5,
        limit: 30,
    };
    assert_eq!(cq.limit, 100);
    assert_eq!(sq.limit, 30);
}

#[test]
fn prediction_hyperliquid_and_error_contracts() {
    assert_eq!(PredictionRange::default(), PredictionRange::All);
    let mut range_set = HashSet::new();
    for range in PredictionRange::ALL {
        let json = serde_json::to_string(&range).unwrap();
        assert_eq!(
            serde_json::from_str::<PredictionRange>(&json).unwrap(),
            range
        );
        assert!(range_set.insert(range));
    }
    assert_eq!(range_set.len(), 6);

    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let ev_ref = PredictionEventRef {
        route: route.clone(),
        event_id: SmolStr::new_static("ev1"),
    };
    let m_ref = PredictionMarketRef {
        event: ev_ref.clone(),
        market_id: SmolStr::new_static("m1"),
    };
    let l_ref = PredictionLegRef {
        market: m_ref.clone(),
        leg_id: SmolStr::new_static("yes"),
    };
    assert_eq!(
        serde_json::from_str::<PredictionEventRef>(&serde_json::to_string(&ev_ref).unwrap())
            .unwrap(),
        ev_ref
    );
    assert_eq!(
        serde_json::from_str::<PredictionMarketRef>(&serde_json::to_string(&m_ref).unwrap())
            .unwrap(),
        m_ref
    );
    assert_eq!(
        serde_json::from_str::<PredictionLegRef>(&serde_json::to_string(&l_ref).unwrap()).unwrap(),
        l_ref
    );

    let cat = PredictionCategory {
        key: SmolStr::new_static("crypto"),
        label: SmolStr::new_static("Crypto"),
    };
    let opt = PredictionOptionSummary {
        label: SmolStr::new_static("Yes"),
        probability: Some(Decimal::new(5, 1)),
    };
    let card = PredictionEventCard {
        event: ev_ref.clone(),
        title: SmolStr::new_static("BTC > 100k"),
        category: cat.clone(),
        options: vec![opt],
        volume: Some(Decimal::TEN),
        liquidity: Some(Decimal::ONE),
        end_time: Some(UnixMillis::ZERO),
    };
    let page = PredictionEventsPage {
        events: vec![card],
        categories: vec![cat],
        next_cursor: None,
    };
    let query = PredictionEventsQuery {
        venue: VenueId::Polymarket,
        category: None,
        search: None,
        cursor: None,
        page_size: 24,
    };
    let leg = PredictionLeg {
        leg: l_ref.clone(),
        label: SmolStr::new_static("Yes"),
    };
    let market = PredictionMarket {
        market: m_ref,
        label: SmolStr::new_static("M1"),
        group_key: SmolStr::new_static("g"),
        group_label: SmolStr::new_static("G"),
        open: true,
        headline: true,
        legs: vec![leg],
        default_leg: Some(l_ref.clone()),
    };
    let detail = PredictionEventDetail {
        event: ev_ref,
        title: SmolStr::new_static("T"),
        markets: vec![market],
    };
    let pt = PredictionPricePoint {
        timestamp: UnixMillis::ZERO,
        probability: Decimal::new(5, 1),
    };
    let series = PredictionSeries {
        leg: l_ref.clone(),
        points: vec![pt],
    };
    let pbook = PredictionOrderBook {
        leg: l_ref,
        tick_size: Decimal::new(1, 3),
        bids: Vec::new(),
        asks: Vec::new(),
        last_trade_price: None,
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(page.events.len(), 1);
    assert_eq!(query.page_size, 24);
    assert_eq!(detail.markets.len(), 1);
    assert_eq!(series.points.len(), 1);
    assert_eq!(pbook.tick_size, Decimal::new(1, 3));

    let updates = [
        PredictionOrderBookUpdate::Replace {
            bids: Vec::new(),
            asks: Vec::new(),
            timestamp: UnixMillis::ZERO,
        },
        PredictionOrderBookUpdate::Levels {
            bids: Vec::new(),
            asks: Vec::new(),
            timestamp: UnixMillis::ZERO,
        },
        PredictionOrderBookUpdate::TickSize {
            tick_size: Decimal::new(1, 2),
            timestamp: UnixMillis::ZERO,
        },
        PredictionOrderBookUpdate::LastTrade {
            price: Decimal::new(5, 1),
            timestamp: UnixMillis::ZERO,
        },
    ];
    assert_eq!(updates.len(), 4);

    let fill_dirs = [
        HyperliquidFillDirection::OpenLong,
        HyperliquidFillDirection::CloseLong,
        HyperliquidFillDirection::OpenShort,
        HyperliquidFillDirection::CloseShort,
        HyperliquidFillDirection::LongToShort,
        HyperliquidFillDirection::ShortToLong,
        HyperliquidFillDirection::LiquidatedCrossLong,
        HyperliquidFillDirection::LiquidatedCrossShort,
        HyperliquidFillDirection::LiquidatedIsolatedLong,
        HyperliquidFillDirection::LiquidatedIsolatedShort,
        HyperliquidFillDirection::PartialBorrowLiquidation,
        HyperliquidFillDirection::BackstopBorrowLiquidation,
        HyperliquidFillDirection::AutoDeleveraging,
        HyperliquidFillDirection::Settlement,
        HyperliquidFillDirection::NetChildVaults,
        HyperliquidFillDirection::Buy,
        HyperliquidFillDirection::Sell,
        HyperliquidFillDirection::SpotDustConversion,
    ];
    let fd_set: HashSet<HyperliquidFillDirection> = fill_dirs.into_iter().collect();
    assert_eq!(fd_set.len(), 18);

    let td_set: HashSet<HyperliquidTransferDirection> = [
        HyperliquidTransferDirection::Incoming,
        HyperliquidTransferDirection::Outgoing,
    ]
    .into_iter()
    .collect();
    assert_eq!(td_set.len(), 2);

    assert!(HyperliquidSpotState::default().balances.is_empty());
    assert!(HyperliquidPerpetualState::default().positions.is_empty());
    assert_ne!(
        HyperliquidOrderKind::Market,
        HyperliquidOrderKind::StopLimit {
            trigger_price: Decimal::ONE
        }
    );

    let addr = EvmAddress::from_bytes([1u8; 20]);
    let key = ListingKey::new(route.clone(), "BTC");
    let errs = [
        (
            MarketError::VenueNotLoaded(VenueId::Binance),
            false,
            "common.market_not_loaded",
        ),
        (
            MarketError::CredentialsRequired(VenueId::Longbridge),
            false,
            "window.market_participants.credentials_required_message",
        ),
        (
            MarketError::UnsupportedCapability {
                route,
                capability: CapabilityId::OrderBook,
            },
            false,
            "error.market.unsupported_capability",
        ),
        (
            MarketError::ListingNotFound(key),
            false,
            "error.market.listing_not_found",
        ),
        (
            MarketError::NoOrderBook,
            false,
            "error.market.no_order_book",
        ),
        (MarketError::RateLimited, true, "error.market.rate_limited"),
        (
            MarketError::Network {
                reason: SmolStr::new_static("net"),
                retryable: true,
            },
            true,
            "error.market.network",
        ),
        (
            MarketError::Network {
                reason: SmolStr::new_static("fatal"),
                retryable: false,
            },
            false,
            "error.market.network",
        ),
        (MarketError::Timeout, true, "error.market.timeout"),
        (
            MarketError::Protocol {
                reason: SmolStr::new_static("proto"),
            },
            false,
            "error.market.protocol",
        ),
        (
            MarketError::InvalidRequest {
                reason: SmolStr::new_static("bad"),
            },
            false,
            "error.market.invalid_request",
        ),
        (MarketError::Cancelled, false, "error.market.cancelled"),
        (
            MarketError::ServiceClosed,
            false,
            "error.market.service_closed",
        ),
    ];
    for (err, expected_retryable, expected_key) in &errs {
        assert_eq!(err.is_retryable(), *expected_retryable);
        assert!(!err.to_string().is_empty());
        assert_eq!(err.i18n_key(), *expected_key);
    }
    assert_ne!(
        VenueLoadState::Loading,
        VenueLoadState::Failed(MarketError::Timeout)
    );
    let _ = addr;
}

#[test]
fn in_memory_market_hub_directory_and_catalog_reader() {
    let hub = InMemoryMarketHub::default();
    assert_eq!(hub.venues(), VenueId::ALL.to_vec());
    for venue in VenueId::ALL {
        assert_eq!(hub.venue_state(venue), VenueLoadState::Unloaded);
        assert!(!hub.needs_credentials(venue));
    }

    let mut states_rx = hub.subscribe_states();
    assert_eq!(states_rx.borrow().len(), 5);
    let mut gen_rx = hub.subscribe_generation();
    assert_eq!(*gen_rx.borrow(), 1);
    assert_eq!(hub.snapshot().generation(), 1);

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = sample_listing(
        route.clone(),
        Instrument::Spot {
            base: SmolStr::new_static("BTC"),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
        "BTCUSDT",
    );
    let next_gen = hub.set_catalog(
        vec![ScopeDescriptor {
            route: route.clone(),
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        vec![listing.clone()],
    );
    assert_eq!(next_gen, 2);
    assert_eq!(hub.snapshot().generation(), 2);
    assert_eq!(hub.snapshot().get(&listing.key), Some(&listing));
    assert!(block_on(gen_rx.changed()).is_ok());
    assert_eq!(*gen_rx.borrow(), 2);

    assert_eq!(
        hub.supported_timeframes(&route).unwrap(),
        vec![TimeFrame::Minute1, TimeFrame::Hour1, TimeFrame::Day1]
    );
    assert_eq!(
        hub.supported_adjustments(&route).unwrap(),
        vec![Adjustment::None]
    );
    assert_eq!(hub.order_book_depth(&route).unwrap(), 100);

    {
        let mut st = hub.state.write();
        st.timeframes
            .insert(route.clone(), vec![TimeFrame::Minute5, TimeFrame::Hour4]);
        st.adjustments
            .insert(route.clone(), vec![Adjustment::Forward]);
        st.order_book_depths.insert(route.clone(), 50);
        st.credentials_needed.insert(VenueId::Longbridge, true);
    }
    assert_eq!(
        hub.supported_timeframes(&route).unwrap(),
        vec![TimeFrame::Minute5, TimeFrame::Hour4]
    );
    assert_eq!(
        hub.supported_adjustments(&route).unwrap(),
        vec![Adjustment::Forward]
    );
    assert_eq!(hub.order_book_depth(&route).unwrap(), 50);

    assert!(hub.needs_credentials(VenueId::Longbridge));
    assert_eq!(
        block_on(hub.load(VenueId::Longbridge)),
        Err(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
    assert_eq!(
        hub.venue_state(VenueId::Longbridge),
        VenueLoadState::Unloaded
    );

    assert_eq!(block_on(hub.load(VenueId::Binance)), Ok(()));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loaded);
    assert!(block_on(states_rx.changed()).is_ok());

    hub.cancel_load(VenueId::Binance);
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);

    hub.set_venue_state(
        VenueId::Okx,
        VenueLoadState::Failed(MarketError::RateLimited),
    );
    assert_eq!(
        hub.venue_state(VenueId::Okx),
        VenueLoadState::Failed(MarketError::RateLimited)
    );
}

#[test]
fn in_memory_market_hub_market_data_queries_and_streams() {
    let hub = InMemoryMarketHub::new();
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let key = ListingKey::new(route.clone(), "BTC/USDT");
    let pred_route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let event_ref = PredictionEventRef {
        route: pred_route,
        event_id: SmolStr::new_static("ev1"),
    };
    let market_ref = PredictionMarketRef {
        event: event_ref.clone(),
        market_id: SmolStr::new_static("m1"),
    };
    let leg_ref = PredictionLegRef {
        market: market_ref,
        leg_id: SmolStr::new_static("yes"),
    };

    let candle_query = CandleQuery {
        listing: key.clone(),
        timeframe: TimeFrame::Minute1,
        adjustment: Adjustment::None,
        start: None,
        end: None,
        limit: 10,
    };
    let stats_query = StatsQuery {
        listing: key.clone(),
        timeframe: StatisticsTimeFrame::Minute5,
        limit: 10,
    };
    let pred_query = PredictionEventsQuery {
        venue: VenueId::Polymarket,
        category: None,
        search: None,
        cursor: None,
        page_size: 20,
    };

    assert_eq!(block_on(hub.candles(candle_query.clone())), Ok(Vec::new()));
    assert_eq!(
        block_on(hub.order_book(key.clone(), 20)),
        Err(MarketError::ListingNotFound(key.clone()))
    );
    assert_eq!(block_on(hub.trades(key.clone(), 20)), Ok(Vec::new()));
    assert_eq!(
        block_on(hub.ticker(key.clone())),
        Err(MarketError::ListingNotFound(key.clone()))
    );
    assert_eq!(block_on(hub.all_tickers(route.clone())), Ok(Vec::new()));
    assert_eq!(
        block_on(hub.open_interest(stats_query.clone())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.top_trader_account_ratio(stats_query.clone())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.top_trader_position_ratio(stats_query.clone())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.long_short_account_ratio(stats_query.clone())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.taker_volume(stats_query.clone())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.prediction_events(pred_query.clone())),
        Ok(PredictionEventsPage {
            events: Vec::new(),
            categories: Vec::new(),
            next_cursor: None,
        })
    );
    assert_eq!(
        block_on(hub.prediction_event(event_ref.clone())),
        Ok(PredictionEventDetail {
            event: event_ref.clone(),
            title: SmolStr::new_static(""),
            markets: Vec::new(),
        })
    );
    assert_eq!(
        block_on(hub.prediction_series(
            event_ref.clone(),
            vec![leg_ref.clone()],
            PredictionRange::All,
        )),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.prediction_order_book(
            event_ref.clone(),
            vec![leg_ref.clone()],
            leg_ref.clone(),
        )),
        Err(MarketError::NoOrderBook)
    );

    let sample_candle = Candle {
        open_time: UnixMillis::ZERO,
        open: Decimal::ONE,
        high: Decimal::TWO,
        low: Decimal::ONE,
        close: Decimal::TWO,
        volume: Decimal::TEN,
        quote_volume: Decimal::TEN,
        is_closed: true,
    };
    let sample_level = OrderBookLevel {
        price: Decimal::ONE,
        quantity: Decimal::TWO,
    };
    let sample_book = OrderBookSnapshot {
        listing: key.clone(),
        sequence: 5,
        timestamp: UnixMillis::ZERO,
        bids: vec![sample_level],
        asks: vec![sample_level],
    };
    let sample_trade = MarketTrade {
        id: 7,
        timestamp: UnixMillis::ZERO,
        side: TradeSide::Buy,
        price: Decimal::ONE,
        quantity: Decimal::TWO,
    };
    let sample_ticker = Ticker {
        listing: key.clone(),
        timestamp: UnixMillis::ZERO,
        monotonic_id: Some(1),
        open: Decimal::ONE,
        high: Some(Decimal::TWO),
        low: Some(Decimal::ONE),
        last: Decimal::TWO,
        volume: Decimal::TEN,
        quote_volume: Some(Decimal::TEN),
        mark_price: None,
        index_price: None,
    };
    let sample_oi = OpenInterestPoint {
        timestamp: UnixMillis::ZERO,
        quantity: Decimal::TEN,
        notional: None,
    };
    let sample_lsr = LongShortRatioPoint {
        timestamp: UnixMillis::ZERO,
        ratio: Decimal::ONE,
    };
    let sample_tv = TakerVolumePoint {
        timestamp: UnixMillis::ZERO,
        buy_volume: Decimal::ONE,
        sell_volume: Decimal::TWO,
    };
    let sample_page = PredictionEventsPage {
        events: Vec::new(),
        categories: vec![PredictionCategory {
            key: SmolStr::new_static("macro"),
            label: SmolStr::new_static("Macro"),
        }],
        next_cursor: Some(SmolStr::new_static("next")),
    };
    let sample_detail = PredictionEventDetail {
        event: event_ref.clone(),
        title: SmolStr::new_static("Rate Cut"),
        markets: Vec::new(),
    };
    let sample_series = vec![PredictionSeries {
        leg: leg_ref.clone(),
        points: vec![PredictionPricePoint {
            timestamp: UnixMillis::ZERO,
            probability: Decimal::new(6, 1),
        }],
    }];
    let sample_pred_book = PredictionOrderBook {
        leg: leg_ref.clone(),
        tick_size: Decimal::new(1, 2),
        bids: vec![sample_level],
        asks: vec![],
        last_trade_price: Some(Decimal::new(5, 1)),
        timestamp: UnixMillis::ZERO,
    };

    {
        let mut st = hub.state.write();
        st.candles.insert(key.clone(), Ok(vec![sample_candle]));
        st.order_books.insert(key.clone(), Ok(sample_book.clone()));
        st.trades.insert(key.clone(), Ok(vec![sample_trade]));
        st.tickers.insert(key.clone(), Ok(sample_ticker.clone()));
        st.all_tickers
            .insert(route.clone(), Ok(vec![sample_ticker.clone()]));
        st.open_interest.insert(key.clone(), Ok(vec![sample_oi]));
        st.top_trader_account_ratio
            .insert(key.clone(), Ok(vec![sample_lsr]));
        st.top_trader_position_ratio
            .insert(key.clone(), Ok(vec![sample_lsr]));
        st.long_short_account_ratio
            .insert(key.clone(), Ok(vec![sample_lsr]));
        st.taker_volume.insert(key.clone(), Ok(vec![sample_tv]));
        st.prediction_pages
            .insert(VenueId::Polymarket, Ok(sample_page.clone()));
        st.prediction_details
            .insert(event_ref.clone(), Ok(sample_detail.clone()));
        st.prediction_series
            .insert(event_ref.clone(), Ok(sample_series.clone()));
        st.prediction_books
            .insert(leg_ref.clone(), Ok(sample_pred_book.clone()));
    }

    assert_eq!(block_on(hub.candles(candle_query)), Ok(vec![sample_candle]));
    assert_eq!(block_on(hub.order_book(key.clone(), 20)), Ok(sample_book));
    assert_eq!(
        block_on(hub.trades(key.clone(), 20)),
        Ok(vec![sample_trade])
    );
    assert_eq!(block_on(hub.ticker(key.clone())), Ok(sample_ticker.clone()));
    assert_eq!(
        block_on(hub.all_tickers(route.clone())),
        Ok(vec![sample_ticker.clone()])
    );
    assert_eq!(
        block_on(hub.open_interest(stats_query.clone())),
        Ok(vec![sample_oi])
    );
    assert_eq!(
        block_on(hub.top_trader_account_ratio(stats_query.clone())),
        Ok(vec![sample_lsr])
    );
    assert_eq!(
        block_on(hub.top_trader_position_ratio(stats_query.clone())),
        Ok(vec![sample_lsr])
    );
    assert_eq!(
        block_on(hub.long_short_account_ratio(stats_query.clone())),
        Ok(vec![sample_lsr])
    );
    assert_eq!(block_on(hub.taker_volume(stats_query)), Ok(vec![sample_tv]));
    assert_eq!(block_on(hub.prediction_events(pred_query)), Ok(sample_page));
    assert_eq!(
        block_on(hub.prediction_event(event_ref.clone())),
        Ok(sample_detail)
    );
    assert_eq!(
        block_on(hub.prediction_series(
            event_ref.clone(),
            vec![leg_ref.clone()],
            PredictionRange::Day1,
        )),
        Ok(sample_series.clone())
    );
    assert_eq!(
        block_on(hub.prediction_order_book(
            event_ref.clone(),
            vec![leg_ref.clone()],
            leg_ref.clone(),
        )),
        Ok(sample_pred_book)
    );

    let mut candle_stream =
        block_on(hub.subscribe_candles(key.clone(), TimeFrame::Minute1, Adjustment::None)).unwrap();
    let mut book_stream = block_on(hub.subscribe_order_book(key.clone(), 20)).unwrap();
    let mut trade_stream = block_on(hub.subscribe_trades(key.clone())).unwrap();
    let mut force_stream = block_on(hub.subscribe_force_orders(route)).unwrap();
    let mut ticker_stream = block_on(hub.subscribe_ticker(key.clone())).unwrap();
    let mut pred_series_stream =
        block_on(hub.subscribe_prediction_series(event_ref.clone(), vec![leg_ref.clone()]))
            .unwrap();
    let mut pred_book_stream =
        block_on(hub.subscribe_prediction_order_book(event_ref, vec![leg_ref.clone()], leg_ref))
            .unwrap();

    let book_update = OrderBookUpdate {
        listing: key.clone(),
        is_snapshot: false,
        first_sequence: 6,
        last_sequence: 6,
        previous_sequence: Some(5),
        timestamp: UnixMillis::ZERO,
        bids: vec![sample_level],
        asks: Vec::new(),
    };
    let force_order = ForceOrder {
        listing: key,
        position_side: PositionSide::Short,
        price: Decimal::TWO,
        quantity: Decimal::ONE,
        timestamp: UnixMillis::ZERO,
    };
    let pred_update = vec![PredictionOrderBookUpdate::LastTrade {
        price: Decimal::new(55, 2),
        timestamp: UnixMillis::ZERO,
    }];

    {
        let st = hub.state.read();
        st.candle_producers[0].try_push(sample_candle);
        st.book_producers[0].try_push(book_update.clone());
        st.trade_producers[0].try_push(sample_trade);
        st.force_order_producers[0].try_push(force_order.clone());
        st.ticker_producers[0].try_push(sample_ticker.clone());
        st.pred_series_producers[0].try_push(sample_series.clone());
        st.pred_book_producers[0].try_push(pred_update.clone());
    }

    assert_eq!(
        block_on(candle_stream.recv()),
        Some(StreamEvent::Item(sample_candle))
    );
    assert_eq!(
        block_on(book_stream.recv()),
        Some(StreamEvent::Item(book_update))
    );
    assert_eq!(
        block_on(trade_stream.recv()),
        Some(StreamEvent::Item(sample_trade))
    );
    assert_eq!(
        block_on(force_stream.recv()),
        Some(StreamEvent::Item(force_order))
    );
    assert_eq!(
        block_on(ticker_stream.recv()),
        Some(StreamEvent::Item(sample_ticker))
    );
    assert_eq!(
        block_on(pred_series_stream.recv()),
        Some(StreamEvent::Item(sample_series))
    );
    assert_eq!(
        block_on(pred_book_stream.recv()),
        Some(StreamEvent::Item(pred_update))
    );

    let prod = hub.state.write().candle_producers.pop().unwrap();
    prod.close(StreamCloseReason::Completed);
    assert_eq!(
        block_on(candle_stream.recv()),
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Completed
        )))
    );
}

#[test]
fn in_memory_market_hub_hyperliquid_wallet_source() {
    let hub = InMemoryMarketHub::new();
    let addr = EvmAddress::from_bytes([7u8; 20]);
    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let key = ListingKey::new(perp_route.clone(), "BTC/USDC:USDC");

    assert_eq!(
        block_on(hub.spot_state(spot_route.clone(), addr)),
        Ok(HyperliquidSpotState::default())
    );
    assert_eq!(
        block_on(hub.perpetual_state(perp_route.clone(), addr)),
        Ok(HyperliquidPerpetualState::default())
    );
    assert_eq!(block_on(hub.spot_pairs(spot_route.clone())), Ok(Vec::new()));
    assert_eq!(
        block_on(hub.open_orders(perp_route.clone(), addr)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.historical_orders(vec![perp_route.clone()], addr)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.user_fills(vec![perp_route.clone()], addr, false)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.user_fills_by_time(
            vec![perp_route.clone()],
            addr,
            UnixMillis::ZERO,
            UnixMillis::ZERO,
        )),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.user_ledger(vec![perp_route.clone()], addr, UnixMillis::ZERO)),
        Ok(Vec::new())
    );

    let spot_state = HyperliquidSpotState {
        balances: vec![HyperliquidSpotBalance {
            asset: SmolStr::new_static("USDC"),
            total: Decimal::TEN,
            hold: Decimal::ONE,
        }],
    };
    let perp_state = HyperliquidPerpetualState {
        positions: vec![HyperliquidPerpetualPosition {
            listing: key.clone(),
            size: Decimal::ONE,
            side: PositionSide::Long,
            entry_price: Some(Decimal::TEN),
            mark_price: Some(Decimal::TEN),
            liquidation_price: None,
            position_value: Some(Decimal::TEN),
            unrealized_pnl: Decimal::ZERO,
            margin: Some(Decimal::ONE),
            funding_since_open: Decimal::ZERO,
        }],
    };
    let spot_pair = HyperliquidSpotPair {
        base: SmolStr::new_static("PURR"),
        quote: SmolStr::new_static("USDC"),
    };
    let open_order = HyperliquidOpenOrder {
        listing: key.clone(),
        order_id: 1,
        side: TradeSide::Buy,
        quantity: Decimal::ONE,
        price: Decimal::TEN,
        kind: HyperliquidOrderKind::Limit,
        reduce_only: false,
        timestamp: UnixMillis::ZERO,
    };
    let hist_order = HyperliquidHistoricalOrder {
        listing: key.clone(),
        order_id: 2,
        side: TradeSide::Sell,
        quantity: Decimal::ONE,
        price: Decimal::TEN,
        kind: HyperliquidOrderKind::Market,
        reduce_only: true,
        status: SmolStr::new_static("filled"),
        timestamp: UnixMillis::ZERO,
    };
    let user_fill = HyperliquidUserFill {
        address: addr,
        listing: key.clone(),
        tid: 10,
        timestamp: UnixMillis::ZERO,
        side: TradeSide::Buy,
        quantity: Decimal::ONE,
        price: Decimal::TEN,
        start_position: Decimal::ZERO,
        closed_pnl: Decimal::ZERO,
        fee: Decimal::ZERO,
        fee_token: SmolStr::new_static("USDC"),
        liquidation: false,
        direction: Some(HyperliquidFillDirection::OpenLong),
    };
    let ledger_event = HyperliquidLedgerEvent {
        address: addr,
        hash: SmolStr::new_static("0xabc"),
        kind: SmolStr::new_static("deposit"),
        asset: Some(SmolStr::new_static("USDC")),
        amount: Some(Decimal::TEN),
        value: Some(Decimal::TEN),
        transfer_direction: Some(HyperliquidTransferDirection::Incoming),
        timestamp: UnixMillis::ZERO,
    };
    let asset_ctx = HyperliquidAssetContext {
        listing: key,
        mark_price: Some(Decimal::TEN),
        mid_price: Some(Decimal::TEN),
    };

    {
        let mut st = hub.state.write();
        st.hl_spot_states.insert(addr, Ok(spot_state.clone()));
        st.hl_perp_states.insert(addr, Ok(perp_state.clone()));
        st.hl_spot_pairs.push(spot_pair.clone());
        st.hl_open_orders.insert(addr, Ok(vec![open_order.clone()]));
        st.hl_historical_orders
            .insert(addr, Ok(vec![hist_order.clone()]));
        st.hl_user_fills.insert(addr, Ok(vec![user_fill.clone()]));
        st.hl_user_ledger
            .insert(addr, Ok(vec![ledger_event.clone()]));
    }

    assert_eq!(
        block_on(hub.spot_state(spot_route.clone(), addr)),
        Ok(spot_state)
    );
    assert_eq!(
        block_on(hub.perpetual_state(perp_route.clone(), addr)),
        Ok(perp_state)
    );
    assert_eq!(block_on(hub.spot_pairs(spot_route)), Ok(vec![spot_pair]));
    assert_eq!(
        block_on(hub.open_orders(perp_route.clone(), addr)),
        Ok(vec![open_order])
    );
    assert_eq!(
        block_on(hub.historical_orders(vec![perp_route.clone()], addr)),
        Ok(vec![hist_order])
    );
    assert_eq!(
        block_on(hub.user_fills(vec![perp_route.clone()], addr, true)),
        Ok(vec![user_fill.clone()])
    );
    assert_eq!(
        block_on(hub.user_fills_by_time(
            vec![perp_route.clone()],
            addr,
            UnixMillis::ZERO,
            UnixMillis::ZERO,
        )),
        Ok(vec![user_fill.clone()])
    );
    assert_eq!(
        block_on(hub.user_ledger(vec![perp_route.clone()], addr, UnixMillis::ZERO)),
        Ok(vec![ledger_event.clone()])
    );

    let mut fills_stream =
        block_on(hub.subscribe_user_fills(vec![perp_route.clone()], addr)).unwrap();
    let mut ledger_stream =
        block_on(hub.subscribe_user_ledger(vec![perp_route.clone()], addr)).unwrap();
    let mut ctx_stream = block_on(hub.subscribe_fast_contexts(vec![perp_route])).unwrap();

    let u1 = HyperliquidWalletUpdate::UserFills {
        is_snapshot: true,
        fills: vec![user_fill],
    };
    let u2 = HyperliquidWalletUpdate::UserLedger {
        is_snapshot: false,
        events: vec![ledger_event],
    };
    let u3 = HyperliquidWalletUpdate::FastAssetContexts {
        contexts: vec![asset_ctx],
    };

    {
        let st = hub.state.read();
        st.hl_producers[0].try_push(u1.clone());
        st.hl_producers[1].try_push(u2.clone());
        st.hl_producers[2].try_push(u3.clone());
    }

    assert_eq!(block_on(fills_stream.recv()), Some(StreamEvent::Item(u1)));
    assert_eq!(block_on(ledger_stream.recv()), Some(StreamEvent::Item(u2)));
    assert_eq!(block_on(ctx_stream.recv()), Some(StreamEvent::Item(u3)));
    let _ = InMemoryMarketState::default();
}

#[test]
fn in_memory_market_hub_concurrent_readers_writers_and_stream_backpressure() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let hub = Arc::new(InMemoryMarketHub::new());
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let key = ListingKey::new(route.clone(), "BTC/USDT");

        let mut gen_rx = hub.subscribe_generation();
        let mut state_rx = hub.subscribe_states();

        let writer_hub = Arc::clone(&hub);
        let writer_route = route.clone();
        let writer = tokio::spawn(async move {
            for round in 0..40u64 {
                let inst = Instrument::Spot {
                    base: SmolStr::new(format!("T{round}")),
                    quote: SmolStr::new_static("USDT"),
                    disambiguator: None,
                };
                let g = writer_hub.set_catalog(
                    vec![ScopeDescriptor {
                        route: writer_route.clone(),
                        capabilities: CapabilitySet::bit(CapabilityId::OrderBook),
                        has_catalog: true,
                    }],
                    vec![sample_listing(writer_route.clone(), inst, "NATIVE")],
                );
                assert!(g >= 2);
                let next_state = if round % 2 == 0 {
                    VenueLoadState::Loading
                } else {
                    VenueLoadState::Loaded
                };
                writer_hub.set_venue_state(VenueId::Binance, next_state);
                tokio::task::yield_now().await;
            }
        });

        let mut readers = Vec::new();
        for _ in 0..4 {
            let reader_hub = Arc::clone(&hub);
            readers.push(tokio::spawn(async move {
                let mut prev_gen = 1u64;
                for _ in 0..60 {
                    let snap = reader_hub.snapshot();
                    assert!(snap.generation() >= prev_gen);
                    prev_gen = snap.generation();
                    let _ = reader_hub.venue_state(VenueId::Binance);
                    tokio::task::yield_now().await;
                }
            }));
        }

        writer.await.unwrap();
        for r in readers {
            r.await.unwrap();
        }
        assert!(gen_rx.borrow_and_update().ge(&41));
        assert!(
            state_rx
                .borrow_and_update()
                .iter()
                .any(|(v, _)| *v == VenueId::Binance)
        );

        let mut trade_stream = hub.subscribe_trades(key.clone()).await.unwrap();
        let dropped_stream = hub.subscribe_trades(key).await.unwrap();
        drop(dropped_stream);

        {
            let st = hub.state.read();
            let sample_trade = MarketTrade {
                id: 1,
                timestamp: UnixMillis::ZERO,
                side: TradeSide::Buy,
                price: Decimal::ONE,
                quantity: Decimal::ONE,
            };
            assert!(st.trade_producers[1].is_closed());
            assert_eq!(
                st.trade_producers[1].try_push(sample_trade),
                PushOutcome::Closed
            );

            for seq in 0..64u64 {
                let trade = MarketTrade {
                    id: seq,
                    timestamp: UnixMillis::ZERO,
                    side: TradeSide::Buy,
                    price: Decimal::ONE,
                    quantity: Decimal::ONE,
                };
                assert_eq!(
                    st.trade_producers[0].try_push(trade),
                    PushOutcome::Delivered
                );
            }
            let overflow_trade = MarketTrade {
                id: 64,
                timestamp: UnixMillis::ZERO,
                side: TradeSide::Sell,
                price: Decimal::TWO,
                quantity: Decimal::ONE,
            };
            assert_eq!(
                st.trade_producers[0].try_push(overflow_trade),
                PushOutcome::BackpressureGap
            );
        }

        assert_eq!(trade_stream.state(), StreamState::Resyncing);
        assert_eq!(trade_stream.recv().await, Some(StreamEvent::GapDetected));
        for seq in 0..64u64 {
            match trade_stream.recv().await {
                Some(StreamEvent::Item(t)) => assert_eq!(t.id, seq),
                other => panic!("expected item {seq}, got {other:?}"),
            }
        }
    });
}

fn venue_strategy() -> impl Strategy<Value = VenueId> {
    (0usize..VenueId::ALL.len()).prop_map(|idx| VenueId::ALL[idx])
}

proptest! {
    #[test]
    fn venue_mask_algebraic_and_roundtrip_invariants(
        raw_a in any::<u8>(),
        raw_b in any::<u8>(),
        raw_c in any::<u8>(),
        venues_a in prop::collection::vec(venue_strategy(), 0..10),
        venues_b in prop::collection::vec(venue_strategy(), 0..10),
        v1 in venue_strategy(),
        v2 in venue_strategy(),
    ) {
        let a = VenueMask::from_bits_truncate(raw_a);
        let b = VenueMask::from_bits_truncate(raw_b);
        let c = VenueMask::from_bits_truncate(raw_c);

        prop_assert_eq!(a.bits(), raw_a & VenueMask::ALL.bits());
        prop_assert_eq!(VenueMask::from_bits_truncate(a.bits()), a);
        prop_assert_eq!(a.is_empty(), a.bits() == 0);
        prop_assert_eq!(a.len(), a.iter().count());

        let collected: Vec<VenueId> = a.iter().collect();
        for pair in collected.windows(2) {
            prop_assert!(pair[0] < pair[1]);
        }
        prop_assert_eq!(VenueMask::from_slice(&collected), a);
        prop_assert_eq!(collected.iter().collect::<VenueMask>(), a);
        prop_assert_eq!(collected.into_iter().collect::<VenueMask>(), a);

        let from_slice_a = VenueMask::from_slice(&venues_a);
        let from_slice_b = VenueMask::from_slice(&venues_b);
        for v in VenueId::ALL {
            prop_assert_eq!(from_slice_a.contains(v), venues_a.contains(&v));
            prop_assert_eq!(from_slice_b.contains(v), venues_b.contains(&v));
            prop_assert_eq!((a | b).contains(v), a.contains(v) || b.contains(v));
            prop_assert_eq!((a & b).contains(v), a.contains(v) && b.contains(v));
            prop_assert_eq!((a - b).contains(v), a.contains(v) && !b.contains(v));
        }

        prop_assert_eq!(a | VenueMask::EMPTY, a);
        prop_assert_eq!(a & VenueMask::ALL, a);
        prop_assert_eq!(a & VenueMask::EMPTY, VenueMask::EMPTY);
        prop_assert_eq!(a - VenueMask::EMPTY, a);
        prop_assert_eq!(a - a, VenueMask::EMPTY);
        prop_assert_eq!(a.union(b), a | b);
        prop_assert_eq!(a.intersection(b), a & b);
        prop_assert_eq!(a.difference(b), a - b);
        prop_assert_eq!((a | b) | c, a | (b | c));
        prop_assert_eq!((a & b) & c, a & (b & c));
        prop_assert_eq!(a & (b | c), (a & b) | (a & c));
        prop_assert_eq!(a | (b & c), (a | b) & (a | c));

        let mut mut_a = a;
        mut_a |= b;
        prop_assert_eq!(mut_a, a | b);
        let mut mut_and = a;
        mut_and &= b;
        prop_assert_eq!(mut_and, a & b);

        let single_v1 = VenueMask::single(v1);
        prop_assert_eq!(VenueMask::from(v1), single_v1);
        prop_assert_eq!(single_v1.len(), 1);
        prop_assert!(single_v1.contains(v1));
        prop_assert_eq!(a.with(v1), a | single_v1);
        prop_assert_eq!(a.without(v1), a - single_v1);

        let mut ins = a;
        ins.insert(v1);
        ins.insert(v2);
        prop_assert_eq!(ins, a.with(v1).with(v2));
        ins.remove(v1);
        prop_assert_eq!(ins, a.with(v2).without(v1));
    }
}

#[test]
fn venue_mask_layout_and_basics() {
    assert_eq!(std::mem::size_of::<VenueMask>(), 1);
    assert_eq!(std::mem::align_of::<VenueMask>(), 1);
    assert_eq!(VenueMask::empty(), VenueMask::EMPTY);
    assert_eq!(VenueMask::default(), VenueMask::EMPTY);
    assert_eq!(VenueMask::ALL.len(), VenueId::ALL.len());
    assert_eq!(VenueMask::ALL.bits(), 0b0001_1111);
    assert_eq!(VenueMask::from_bits_truncate(u8::MAX), VenueMask::ALL);
    let ordered: Vec<VenueId> = VenueMask::ALL.iter().collect();
    assert_eq!(ordered, VenueId::ALL.to_vec());
    assert!(VenueMask::EMPTY < VenueMask::ALL);
    let mut set = HashSet::new();
    assert!(set.insert(VenueMask::single(VenueId::Binance)));
    assert!(!set.insert(VenueMask::from(VenueId::Binance)));
}

#[test]
fn in_memory_market_hub_load_fixtures_outcomes_and_disconnect() {
    let hub = InMemoryMarketHub::new();
    let mut states_rx = hub.subscribe_states();
    let mut gen_rx = hub.subscribe_generation();

    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let binance_listing = sample_listing(
        binance_route.clone(),
        Instrument::Spot {
            base: SmolStr::new_static("BTC"),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
        "BTCUSDT",
    );
    let okx_listing = sample_listing(
        okx_route.clone(),
        Instrument::Spot {
            base: SmolStr::new_static("ETH"),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
        "ETH-USDT",
    );

    hub.set_venue_load_fixture(
        VenueId::Binance,
        vec![ScopeDescriptor {
            route: binance_route.clone(),
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        vec![binance_listing.clone()],
    );
    hub.set_venue_load_fixture(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: okx_route.clone(),
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        vec![okx_listing.clone()],
    );

    assert!(!hub.is_loaded(VenueId::Binance));
    assert_eq!(block_on(hub.load(VenueId::Binance)), Ok(()));
    assert!(hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.take_load_calls(), vec![VenueId::Binance]);
    assert_eq!(
        hub.snapshot().get(&binance_listing.key),
        Some(&binance_listing)
    );
    assert!(block_on(gen_rx.changed()).is_ok());
    assert!(block_on(states_rx.changed()).is_ok());

    assert_eq!(block_on(hub.load(VenueId::Okx)), Ok(()));
    assert!(hub.is_loaded(VenueId::Okx));
    assert_eq!(
        hub.snapshot().get(&binance_listing.key),
        Some(&binance_listing)
    );
    assert_eq!(hub.snapshot().get(&okx_listing.key), Some(&okx_listing));

    assert_eq!(block_on(hub.load(VenueId::Binance)), Ok(()));
    assert_eq!(hub.snapshot().listings_for_route(&binance_route).count(), 1);
    assert_eq!(hub.take_load_calls(), vec![VenueId::Okx, VenueId::Binance]);

    hub.set_venue_load_result(VenueId::Hyperliquid, Err(MarketError::Timeout));
    assert_eq!(
        block_on(hub.load(VenueId::Hyperliquid)),
        Err(MarketError::Timeout)
    );
    assert!(!hub.is_loaded(VenueId::Hyperliquid));
    assert_eq!(
        hub.venue_state(VenueId::Hyperliquid),
        VenueLoadState::Failed(MarketError::Timeout)
    );
    assert_eq!(hub.take_load_calls(), vec![VenueId::Hyperliquid]);

    hub.set_venue_load_result(VenueId::Hyperliquid, Ok(()));
    assert_eq!(block_on(hub.load(VenueId::Hyperliquid)), Ok(()));
    assert!(hub.is_loaded(VenueId::Hyperliquid));

    hub.cancel_load(VenueId::Hyperliquid);
    assert!(!hub.is_loaded(VenueId::Hyperliquid));
    assert_eq!(
        hub.state.read().cancel_load_calls,
        vec![VenueId::Hyperliquid]
    );

    let gen_before_disconnect = hub.snapshot().generation();
    block_on(hub.disconnect(VenueId::Binance));
    assert!(!hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);
    assert_eq!(hub.take_disconnect_calls(), vec![VenueId::Binance]);
    assert_eq!(hub.snapshot().get(&binance_listing.key), None);
    assert!(!hub.snapshot().is_route_loaded(&binance_route));
    assert_eq!(hub.snapshot().get(&okx_listing.key), Some(&okx_listing));
    assert!(hub.snapshot().is_route_loaded(&okx_route));
    assert!(hub.snapshot().generation() > gen_before_disconnect);
    let latest_states = states_rx.borrow_and_update().clone();
    assert!(
        latest_states
            .iter()
            .any(|(v, st)| *v == VenueId::Binance && *st == VenueLoadState::Unloaded)
    );

    hub.state.write().disconnect_clears_catalog = false;
    let gen_before_preserve = hub.snapshot().generation();
    block_on(hub.disconnect(VenueId::Okx));
    assert!(!hub.is_loaded(VenueId::Okx));
    assert_eq!(hub.take_disconnect_calls(), vec![VenueId::Okx]);
    assert_eq!(hub.snapshot().get(&okx_listing.key), Some(&okx_listing));
    assert_eq!(hub.snapshot().generation(), gen_before_preserve);
}

#[test]
fn venue_mask_boundary_duplicates_truncation_and_canonical_order() {
    assert_eq!(VenueMask::from_slice(&[]), VenueMask::EMPTY);
    assert!(VenueMask::EMPTY.is_empty());
    assert_eq!(VenueMask::EMPTY.len(), 0);
    assert_eq!(VenueMask::EMPTY.iter().count(), 0);

    assert_eq!(VenueMask::from_bits_truncate(0b1110_0000), VenueMask::EMPTY);
    assert_eq!(
        VenueMask::from_bits_truncate(0b1110_0101),
        VenueMask::from_slice(&[VenueId::Binance, VenueId::Hyperliquid])
    );

    let dup_reversed = VenueMask::from_slice(&[
        VenueId::Polymarket,
        VenueId::Binance,
        VenueId::Polymarket,
        VenueId::Longbridge,
        VenueId::Okx,
        VenueId::Hyperliquid,
        VenueId::Binance,
    ]);
    assert_eq!(dup_reversed, VenueMask::ALL);
    assert_eq!(dup_reversed.len(), VenueId::ALL.len());
    assert_eq!(
        dup_reversed.iter().collect::<Vec<_>>(),
        VenueId::ALL.to_vec()
    );

    let empty_iter_mask: VenueMask = std::iter::empty::<VenueId>().collect();
    assert_eq!(empty_iter_mask, VenueMask::EMPTY);
    let partial_dups = [VenueId::Polymarket, VenueId::Okx, VenueId::Polymarket];
    let partial_mask: VenueMask = partial_dups.iter().collect();
    assert_eq!(
        partial_mask.iter().collect::<Vec<_>>(),
        vec![VenueId::Okx, VenueId::Polymarket]
    );

    let mut m = VenueMask::single(VenueId::Okx);
    m.insert(VenueId::Okx);
    assert_eq!(m.len(), 1);
    m.remove(VenueId::Binance);
    assert_eq!(m.len(), 1);
    m.remove(VenueId::Okx);
    assert!(m.is_empty());
}

#[test]
fn venue_directory_probe_idle_venues_default_and_in_memory_counter() {
    struct DefaultProbeVenueDirectory {
        states_tx: tokio::sync::watch::Sender<Arc<[(VenueId, VenueLoadState)]>>,
    }

    impl VenueDirectory for DefaultProbeVenueDirectory {
        fn venues(&self) -> Vec<VenueId> {
            vec![VenueId::Binance]
        }

        fn venue_state(&self, _venue: VenueId) -> VenueLoadState {
            VenueLoadState::Loaded
        }

        fn subscribe_states(
            &self,
        ) -> tokio::sync::watch::Receiver<Arc<[(VenueId, VenueLoadState)]>> {
            self.states_tx.subscribe()
        }

        fn needs_credentials(&self, _venue: VenueId) -> bool {
            false
        }

        fn load(
            &self,
            _venue: VenueId,
        ) -> data_core::download::BoxFuture<'_, Result<(), MarketError>> {
            Box::pin(async { Ok(()) })
        }

        fn cancel_load(&self, _venue: VenueId) {}

        fn disconnect(&self, _venue: VenueId) -> data_core::download::BoxFuture<'_, ()> {
            Box::pin(async {})
        }
    }

    let (states_tx, _) =
        tokio::sync::watch::channel(Arc::from([(VenueId::Binance, VenueLoadState::Loaded)]));
    let default_dir = DefaultProbeVenueDirectory { states_tx };
    assert!(default_dir.is_loaded(VenueId::Binance));
    default_dir.probe_idle_venues();

    let hub = InMemoryMarketHub::new();
    assert_eq!(hub.probe_idle_request_count(), 0);
    hub.probe_idle_venues();
    assert_eq!(hub.probe_idle_request_count(), 1);
    hub.probe_idle_venues();
    assert_eq!(hub.probe_idle_request_count(), 2);
}
