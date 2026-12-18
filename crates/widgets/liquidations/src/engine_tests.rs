use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use market_model::{
    instrument::{
        CatalogSnapshot, Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::{ForceOrder, PositionSide},
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        OKX_SWAP, ScopeDescriptor, VenueId, VenueRoute,
    },
};
use smol_str::{SmolStr, format_smolstr};

use super::engine::*;
use crate::config::MinNotionalFilter;

fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("valid decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid ts")
}

fn perp_listing(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    settle: &str,
    status: ListingStatus,
) -> ListingInfo {
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: SmolStr::new(settle),
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status,
        description: None,
        native_symbol: format_smolstr!("{base}{quote}"),
        price_tick: dec("0.1"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::EMPTY.with(CapabilityId::ForceOrder),
    }
}

fn spot_listing(route: &VenueRoute, base: &str, quote: &str) -> ListingInfo {
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: format_smolstr!("{base}{quote}"),
        price_tick: dec("0.1"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::EMPTY.with(CapabilityId::Tickers),
    }
}

#[test]
fn venue_mask_from_selected_and_intersects() {
    assert_eq!(VenueMask::from_selected(&[]), VenueMask::ALL);
    let binance_only = VenueMask::from_selected(&[VenueId::Binance]);
    assert!(binance_only.allows(VenueId::Binance));
    assert!(!binance_only.allows(VenueId::Okx));

    let okx_only = VenueMask::from_selected(&[VenueId::Okx]);
    assert!(!binance_only.intersects(okx_only));

    let both = VenueMask::from_selected(&[VenueId::Binance, VenueId::Okx]);
    assert!(both.intersects(binance_only));
    assert!(both.intersects(okx_only));
}

#[test]
fn reconcile_catalog_dedup_excludes_terminal_spot_and_non_force_order() {
    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let hl_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);

    let caps_fo = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);
    let caps_no_fo = CapabilitySet::EMPTY.with(CapabilityId::Tickers);

    let scopes = vec![
        ScopeDescriptor {
            route: binance_perp.clone(),
            capabilities: caps_fo,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: binance_spot.clone(),
            capabilities: caps_no_fo,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_swap.clone(),
            capabilities: caps_fo,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_perp.clone(),
            capabilities: caps_no_fo,
            has_catalog: true,
        },
    ];

    let listings = vec![
        perp_listing(&binance_perp, "ETH", "USDT", "USDT", ListingStatus::Trading),
        perp_listing(&binance_perp, "BTC", "USDT", "USDT", ListingStatus::Trading),
        perp_listing(&binance_perp, "BTC", "USDC", "USDC", ListingStatus::Trading),
        perp_listing(&binance_perp, "OLD", "USDT", "USDT", ListingStatus::Expired),
        spot_listing(&binance_spot, "ADA", "USDT"),
        perp_listing(&okx_swap, "BTC", "USDT", "USDT", ListingStatus::Trading),
        perp_listing(&okx_swap, "SOL", "USDT", "USDT", ListingStatus::Trading),
        perp_listing(&okx_swap, "DEAD", "USDT", "USDT", ListingStatus::Settled),
        perp_listing(&hl_perp, "HYPE", "USDC", "USDC", ListingStatus::Trading),
    ];

    let snapshot = CatalogSnapshot::new(1, scopes, listings);
    let b_keys = collect_perpetual_listing_keys(&snapshot, &binance_perp);
    assert_eq!(b_keys.len(), 3);
    let o_keys = collect_perpetual_listing_keys(&snapshot, &okx_swap);
    assert_eq!(o_keys.len(), 2);

    let mut engine = LiquidationsEngine::new();
    let _ = engine.reconcile_catalog(&snapshot);

    assert_eq!(
        engine.available_symbols_for_mask(VenueMask::ALL),
        vec![
            SmolStr::new_static("BTC/USDC:USDC"),
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("ETH/USDT:USDT"),
            SmolStr::new_static("SOL/USDT:USDT"),
        ]
    );
    assert_eq!(
        engine.available_symbols_for_mask(VenueMask::from_selected(&[VenueId::Binance])),
        vec![
            SmolStr::new_static("BTC/USDC:USDC"),
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("ETH/USDT:USDT"),
        ]
    );
    assert_eq!(
        engine.available_symbols_for_mask(VenueMask::from_selected(&[VenueId::Okx])),
        vec![
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("SOL/USDT:USDT"),
        ]
    );
    assert!(
        engine.is_symbol_available_for_mask(
            "BTC/USDT:USDT",
            VenueMask::from_selected(&[VenueId::Okx])
        )
    );
    assert!(
        !engine.is_symbol_available_for_mask(
            "ETH/USDT:USDT",
            VenueMask::from_selected(&[VenueId::Okx])
        )
    );
    assert!(!engine.is_symbol_available_for_mask("HYPE/USDC:USDC", VenueMask::ALL));
    assert!(!engine.is_symbol_available_for_mask("OLD/USDT:USDT", VenueMask::ALL));
}

#[test]
fn prune_and_apply_filters_exact_symbol_matching() {
    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let caps_fo = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);

    let mut engine = LiquidationsEngine::new();
    let mut persisted = vec![
        SmolStr::new_static("ETH/USDT:USDT"),
        SmolStr::new_static("SOL/USDT:USDT"),
    ];
    assert!(!engine.prune_symbols_for_selected_venues(&[VenueId::Okx], &mut persisted));
    assert_eq!(persisted.len(), 2);

    let snapshot = CatalogSnapshot::new(
        1,
        vec![
            ScopeDescriptor {
                route: binance_perp.clone(),
                capabilities: caps_fo,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_swap.clone(),
                capabilities: caps_fo,
                has_catalog: true,
            },
        ],
        vec![
            perp_listing(&binance_perp, "BTC", "USDT", "USDT", ListingStatus::Trading),
            perp_listing(&binance_perp, "BTC", "USDC", "USDC", ListingStatus::Trading),
            perp_listing(&binance_perp, "ETH", "USDT", "USDT", ListingStatus::Trading),
            perp_listing(&okx_swap, "SOL", "USDT", "USDT", ListingStatus::Trading),
        ],
    );
    let _ = engine.reconcile_catalog(&snapshot);

    assert!(engine.prune_symbols_for_selected_venues(&[VenueId::Okx], &mut persisted));
    assert_eq!(persisted, vec![SmolStr::new_static("SOL/USDT:USDT")]);

    let btc_usdt = ListingKey::new(binance_perp.clone(), "BTC/USDT:USDT");
    let btc_usdc = ListingKey::new(binance_perp, "BTC/USDC:USDC");
    let mut flash = Vec::new();
    let mut audio = Vec::new();
    let _ = engine.ingest_live_batch(
        &[
            ForceOrder {
                listing: btc_usdt.clone(),
                position_side: PositionSide::Short,
                price: dec("50000"),
                quantity: dec("1"),
                timestamp: ts(1_000),
            },
            ForceOrder {
                listing: btc_usdc,
                position_side: PositionSide::Long,
                price: dec("50000"),
                quantity: dec("2"),
                timestamp: ts(2_000),
            },
        ],
        1.0,
        &mut flash,
        &mut audio,
    );
    assert_eq!(engine.unified_rows().len(), 2);

    let filter_syms = vec![SmolStr::new_static("BTC/USDT:USDT")];
    assert!(engine.apply_filters(&[], &filter_syms, MinNotionalFilter::All));
    assert!(!engine.apply_filters(
        &[],
        &[
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("BTC/USDT:USDT"),
        ],
        MinNotionalFilter::All,
    ));
    assert_eq!(engine.unified_rows().len(), 1);
    assert_eq!(
        engine
            .listing(engine.unified_rows()[0].listing_id)
            .map(|l| &l.key),
        Some(&btc_usdt)
    );
}
