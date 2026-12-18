use std::{sync::Arc, time::Duration};

use data_core::decimal::{Decimal, parse_decimal};
use market_model::{
    instrument::ListingStatus,
    ports::CatalogReader,
    venue::{BINANCE_SPOT, HYPERLIQUID_CORE_SPOT, OKX_SPOT, ScopeDescriptor, VenueId, VenueRoute},
};
use proptest::prelude::*;
use ui::{
    kit::icon::IconName,
    math::{LogicalSize, px},
};
use widget::{
    contract::Widget,
    descriptor::{InstrumentRole, WidgetCategory},
    persistence::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion},
};
use widget_volume_heatmap::{
    config::VolumeHeatmapConfig,
    model::{
        DEFAULT_ATTEMPT_TIMEOUT, DEFAULT_REFRESH_INTERVAL, MAX_TICKERS_PER_ROUTE, MAX_TILE_LIMIT,
        PriceDirection, RouteTickerAnswer, VolumeHeatmapError, combine_venue_snapshots,
        format_compact_notional, format_countdown, format_integer_grouped, is_excluded_base,
        parse_venue_spot_snapshot, spot_readable_venues, spot_routes_of, venue_brand_icon,
    },
    widget::VolumeHeatmapWidget,
};

use crate::common::{
    ALL_TICKERS_CAPS, FakeHeatmapRig, make_ticker, make_ticker_dec, perp_entry, spot_entry,
};

const EXCLUDED_BASES: [&str; 19] = [
    "USDT", "USDC", "FDUSD", "USD", "USD1", "USDS", "USDE", "DAI", "TUSD", "PYUSD", "RLUSD",
    "USDP", "BUSD", "USDG", "BFUSD", "XUSD", "U", "EUR", "EURI",
];

#[test]
fn config_roundtrip_normalize_and_descriptor_metadata() {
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
    assert_eq!(
        VolumeHeatmapWidget::DESCRIPTOR.min_size,
        LogicalSize::new(px(320.0), px(200.0))
    );
    assert_eq!(DEFAULT_REFRESH_INTERVAL, Duration::from_secs(600));
    assert_eq!(DEFAULT_ATTEMPT_TIMEOUT, Duration::from_secs(15));
    assert_eq!(MAX_TILE_LIMIT, 30);
    assert_eq!(MAX_TICKERS_PER_ROUTE, 10_000);

    let empty: VolumeHeatmapConfig = serde_json::from_str("{}").expect("empty config");
    assert!(empty.venues.is_empty());

    let with_extra: VolumeHeatmapConfig =
        serde_json::from_str(r#"{"venues":["okx","binance","okx"],"futureField":42}"#)
            .expect("ignore unknown");
    let mut normalized = with_extra;
    normalized.normalize();
    assert_eq!(normalized.venues, vec![VenueId::Binance, VenueId::Okx]);

    let encoded = VersionedWidgetConfig::encode(&normalized).expect("encode config");
    assert_eq!(encoded.decode::<VolumeHeatmapConfig>(), Some(normalized));
}

#[test]
fn spot_only_usdt_usdc_filtering_19_excluded_bases_and_error_cases() {
    let rig = FakeHeatmapRig::new();
    let mut b_spot = Vec::new();
    let mut b_tickers = Vec::new();

    for code in EXCLUDED_BASES {
        assert!(is_excluded_base(code), "{code} must be excluded");
        let e = spot_entry(&rig.binance_spot, code, "USDT", &format!("{code}USDT"));
        b_tickers.push(make_ticker(e.key.clone(), "1", "1", "999999999"));
        b_spot.push(e);
    }
    assert!(!is_excluded_base("BTC"));
    assert!(!is_excluded_base("ETH"));
    assert!(!is_excluded_base("SOL"));

    let btc_usdt = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let btc_usdc = spot_entry(&rig.binance_spot, "BTC", "USDC", "BTCUSDC");
    let btc_fdusd = spot_entry(&rig.binance_spot, "BTC", "FDUSD", "BTCFDUSD");
    let btc_usd = spot_entry(&rig.binance_spot, "BTC", "USD", "BTCUSD");
    let btc_eur = spot_entry(&rig.binance_spot, "BTC", "EUR", "BTCEUR");
    let btc_btc = spot_entry(&rig.binance_spot, "ETH", "BTC", "ETHBTC");
    let btc_usdt0 = spot_entry(&rig.binance_spot, "SOL", "USDT0", "SOLUSDT0");

    let mut delisted_eth = spot_entry(&rig.binance_spot, "DELIST", "USDT", "DELISTUSDT");
    delisted_eth.status = ListingStatus::Settled;

    b_tickers.push(make_ticker_dec(
        btc_usdt.key.clone(),
        Some(1),
        parse_decimal("60000").unwrap(),
        parse_decimal("62000").unwrap(),
        Some(parse_decimal("100").unwrap()),
    ));
    b_tickers.push(make_ticker_dec(
        btc_usdt.key.clone(),
        Some(2),
        parse_decimal("60000").unwrap(),
        parse_decimal("63000").unwrap(),
        Some(parse_decimal("500").unwrap()),
    ));
    b_tickers.push(make_ticker_dec(
        btc_usdc.key.clone(),
        Some(1),
        parse_decimal("60000").unwrap(),
        parse_decimal("63000").unwrap(),
        Some(parse_decimal("250").unwrap()),
    ));
    b_tickers.push(make_ticker(
        btc_fdusd.key.clone(),
        "60000",
        "63000",
        "900000",
    ));
    b_tickers.push(make_ticker(btc_usd.key.clone(), "60000", "63000", "900000"));
    b_tickers.push(make_ticker(btc_eur.key.clone(), "60000", "63000", "900000"));
    b_tickers.push(make_ticker(btc_btc.key.clone(), "0.05", "0.06", "900000"));
    b_tickers.push(make_ticker(btc_usdt0.key.clone(), "100", "110", "900000"));
    b_tickers.push(make_ticker(delisted_eth.key.clone(), "10", "11", "900000"));
    b_tickers.push(make_ticker_dec(
        btc_usdt.key.clone(),
        Some(99),
        parse_decimal("60000").unwrap(),
        parse_decimal("63000").unwrap(),
        Some(parse_decimal("-100").unwrap()),
    ));

    b_spot.extend([
        btc_usdt,
        btc_usdc,
        btc_fdusd,
        btc_usd,
        btc_eur,
        btc_btc,
        btc_usdt0,
        delisted_eth,
    ]);

    let perp = perp_entry(&rig.binance_perp, "ONLYPERP", "ONLYPERPUSDT");
    rig.load_binance(b_spot.clone(), vec![perp.clone()]);
    let okx_swap_only = perp_entry(&rig.okx_swap, "OKXSWAP", "OKX-USDT-SWAP");
    rig.upsert_venue(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: rig.okx_swap.clone(),
            capabilities: ALL_TICKERS_CAPS,
            has_catalog: true,
        }],
        vec![okx_swap_only],
    );
    let hl_spot = spot_entry(&rig.hl_spot, "HYPE", "USDC", "HYPEUSDC");
    let hl_perp = perp_entry(&rig.hl_perp, "HYPE", "HYPE-PERP");
    rig.load_hyperliquid(vec![hl_spot], vec![hl_perp]);

    let snap = rig.snapshot();
    assert_eq!(
        spot_readable_venues(&snap),
        vec![VenueId::Binance, VenueId::Hyperliquid]
    );
    assert_eq!(
        spot_routes_of(&snap, VenueId::Binance),
        vec![rig.binance_spot.clone()]
    );
    assert!(spot_routes_of(&snap, VenueId::Okx).is_empty());
    assert_eq!(
        spot_routes_of(&snap, VenueId::Hyperliquid),
        vec![rig.hl_spot.clone()]
    );

    let parsed = parse_venue_spot_snapshot(
        VenueId::Binance,
        vec![
            RouteTickerAnswer {
                listings: b_spot,
                tickers: b_tickers,
            },
            RouteTickerAnswer {
                listings: vec![perp.clone()],
                tickers: vec![make_ticker(perp.key, "10", "12", "999999")],
            },
        ],
    )
    .expect("parse binance");

    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(parsed.entries[0].base.as_str(), "BTC");
    assert!(parsed.entries[0].usdt_listed);
    assert!(parsed.entries[0].usdc_listed);
    assert_eq!(parsed.entries[0].usdt_notional, Decimal::from(500));
    assert_eq!(parsed.entries[0].usdc_notional, Decimal::from(250));

    let unnamed = spot_entry(&rig.binance_spot, "", "USDT", "NONAME");
    let err_unnamed = parse_venue_spot_snapshot(
        VenueId::Binance,
        vec![RouteTickerAnswer {
            listings: vec![unnamed],
            tickers: Vec::new(),
        }],
    )
    .expect_err("unnamed base must fail");
    assert!(matches!(
        err_unnamed,
        VolumeHeatmapError::AssetNotNamed { .. }
    ));

    let b1 = spot_entry(&rig.binance_spot, "OVER", "USDT", "OVERUSDT");
    let o1 = spot_entry(&rig.okx_spot, "OVER", "USDT", "OVER-USDT");
    let s1 = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Binance,
            vec![RouteTickerAnswer {
                listings: vec![b1.clone()],
                tickers: vec![make_ticker_dec(
                    b1.key,
                    Some(1),
                    Decimal::ONE,
                    Decimal::ONE,
                    Some(Decimal::MAX),
                )],
            }],
        )
        .expect("s1"),
    );
    let s2 = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Okx,
            vec![RouteTickerAnswer {
                listings: vec![o1.clone()],
                tickers: vec![make_ticker_dec(
                    o1.key,
                    Some(1),
                    Decimal::ONE,
                    Decimal::ONE,
                    Some(Decimal::ONE),
                )],
            }],
        )
        .expect("s2"),
    );
    let err_overflow =
        combine_venue_snapshots(&[VenueId::Binance, VenueId::Okx], &[s1, s2]).unwrap_err();
    assert!(matches!(
        err_overflow,
        VolumeHeatmapError::NotionalOverflow { .. }
    ));
}

#[test]
fn aggregation_top30_tiebreak_weighted_direction_unlisted_vs_zero_and_formatting() {
    let b_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let o_route = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let h_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);

    let mut b_listings = Vec::new();
    let mut b_tickers = Vec::new();
    let mut o_listings = Vec::new();
    let mut o_tickers = Vec::new();
    let mut h_listings = Vec::new();
    let mut h_tickers = Vec::new();

    let tie_z = spot_entry(&b_route, "ZETA", "USDT", "ZETAUSDT");
    let tie_a = spot_entry(&b_route, "ALFA", "USDT", "ALFAUSDT");
    b_tickers.push(make_ticker(tie_z.key.clone(), "100", "110", "600000"));
    b_tickers.push(make_ticker(tie_a.key.clone(), "100", "90", "600000"));
    b_listings.extend([tie_z, tie_a]);

    let b_dir = spot_entry(&b_route, "DIR", "USDT", "DIRUSDT");
    let o_dir = spot_entry(&o_route, "DIR", "USDT", "DIR-USDT");
    let h_dir_zero_open = spot_entry(&h_route, "DIR", "USDC", "DIRUSDC");
    b_tickers.push(make_ticker(b_dir.key.clone(), "100", "120", "300000"));
    o_tickers.push(make_ticker(o_dir.key.clone(), "100", "90", "100000"));
    h_tickers.push(make_ticker(
        h_dir_zero_open.key.clone(),
        "0",
        "500",
        "100000",
    ));
    b_listings.push(b_dir);
    o_listings.push(o_dir);
    h_listings.push(h_dir_zero_open);

    let b_flat = spot_entry(&b_route, "FLAT0", "USDT", "FLAT0USDT");
    let o_flat = spot_entry(&o_route, "FLAT0", "USDT", "FLAT0-USDT");
    b_tickers.push(make_ticker(b_flat.key.clone(), "0", "120", "250000"));
    o_tickers.push(make_ticker(o_flat.key.clone(), "100", "100", "0"));
    b_listings.push(b_flat);
    o_listings.push(o_flat);

    let b_listed_zero = spot_entry(&b_route, "ZLIST", "USDT", "ZLISTUSDT");
    let o_listed_pos = spot_entry(&o_route, "ZLIST", "USDC", "ZLIST-USDC");
    b_tickers.push(make_ticker(b_listed_zero.key.clone(), "10", "10", "0"));
    o_tickers.push(make_ticker(o_listed_pos.key.clone(), "10", "12", "450000"));
    b_listings.push(b_listed_zero);
    o_listings.push(o_listed_pos);

    let b_all_zero = spot_entry(&b_route, "ALLZERO", "USDT", "ALLZEROUSDT");
    b_tickers.push(make_ticker(b_all_zero.key.clone(), "10", "10", "0"));
    b_listings.push(b_all_zero);

    for i in 0..32usize {
        let base = format!("C{i:02}");
        let be = spot_entry(&b_route, &base, "USDT", &format!("{base}USDT"));
        let vol = format!("{}", (40 - i) * 1000);
        b_tickers.push(make_ticker(be.key.clone(), "100", "105", &vol));
        b_listings.push(be);
    }

    let snap_b = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Binance,
            vec![RouteTickerAnswer {
                listings: b_listings,
                tickers: b_tickers,
            }],
        )
        .unwrap(),
    );
    let snap_o = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Okx,
            vec![RouteTickerAnswer {
                listings: o_listings,
                tickers: o_tickers,
            }],
        )
        .unwrap(),
    );
    let snap_h = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Hyperliquid,
            vec![RouteTickerAnswer {
                listings: h_listings,
                tickers: h_tickers,
            }],
        )
        .unwrap(),
    );

    let tiles = combine_venue_snapshots(
        &[VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid],
        &[snap_b, snap_o, snap_h],
    )
    .expect("combine");

    assert_eq!(tiles.len(), MAX_TILE_LIMIT);
    assert!(!tiles.iter().any(|t| t.base_label == "ALLZERO"));

    assert_eq!(tiles[0].base_label.as_str(), "ALFA");
    assert_eq!(tiles[1].base_label.as_str(), "ZETA");
    assert_eq!(tiles[0].total_notional, Decimal::from(600_000));
    assert_eq!(tiles[1].total_notional, Decimal::from(600_000));
    assert_eq!(tiles[0].direction, PriceDirection::Down);
    assert_eq!(tiles[1].direction, PriceDirection::Up);

    let dir_tile = tiles.iter().find(|t| t.base_label == "DIR").unwrap();
    assert_eq!(dir_tile.total_notional, Decimal::from(500_000));
    assert_eq!(dir_tile.direction, PriceDirection::Up);
    assert_eq!(
        dir_tile.venues.iter().map(|v| v.venue).collect::<Vec<_>>(),
        vec![VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid]
    );

    let flat_tile = tiles.iter().find(|t| t.base_label == "FLAT0").unwrap();
    assert_eq!(flat_tile.direction, PriceDirection::Flat);

    let zlist_tile = tiles.iter().find(|t| t.base_label == "ZLIST").unwrap();
    assert_eq!(zlist_tile.venues.len(), 3);
    let z_okx = &zlist_tile.venues[0];
    let z_bin = &zlist_tile.venues[1];
    let z_hl = &zlist_tile.venues[2];
    assert_eq!(z_okx.venue, VenueId::Okx);
    assert_eq!(z_okx.usdt_notional, None);
    assert_eq!(z_okx.usdc_notional, Some(Decimal::from(450_000)));
    assert_eq!(z_okx.usdt_label, None);
    assert_eq!(z_okx.usdc_label.as_deref(), Some("450,000"));
    assert_eq!(z_bin.venue, VenueId::Binance);
    assert_eq!(z_bin.usdt_notional, Some(Decimal::ZERO));
    assert_eq!(z_bin.usdc_notional, None);
    assert_eq!(z_bin.usdt_label.as_deref(), Some("0"));
    assert_eq!(z_hl.venue, VenueId::Hyperliquid);
    assert_eq!(z_hl.usdt_notional, None);
    assert_eq!(z_hl.usdc_notional, None);
    assert_eq!(z_hl.subtotal, Decimal::ZERO);

    assert_eq!(format_integer_grouped(Decimal::ZERO).as_str(), "0");
    assert_eq!(
        format_integer_grouped(parse_decimal("0.5").unwrap()).as_str(),
        "1"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("1.49").unwrap()).as_str(),
        "1"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("1.5").unwrap()).as_str(),
        "2"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("2.5").unwrap()).as_str(),
        "3"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("-1.5").unwrap()).as_str(),
        "-2"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("999.6").unwrap()).as_str(),
        "1,000"
    );
    assert_eq!(
        format_integer_grouped(parse_decimal("1234567.5").unwrap()).as_str(),
        "1,234,568"
    );
    assert_eq!(
        format_compact_notional(parse_decimal("2490000000").unwrap()).as_str(),
        "2.49B"
    );
    assert_eq!(format_countdown(600_000).as_str(), "10m");
    assert_eq!(format_countdown(60_001).as_str(), "2m");
    assert_eq!(format_countdown(60_000).as_str(), "60s");
    assert_eq!(format_countdown(59_001).as_str(), "60s");
    assert_eq!(format_countdown(3_599_001).as_str(), "1h00m");
    assert_eq!(format_countdown(3_600_000).as_str(), "1h00m");
    assert_eq!(format_countdown(7_140_000).as_str(), "1h59m");
    assert_eq!(format_countdown(7_141_000).as_str(), "2h00m");
    assert_eq!(venue_brand_icon(VenueId::Binance), IconName::BrandBinance);
    assert_eq!(venue_brand_icon(VenueId::Okx), IconName::BrandOkx);
    assert_eq!(
        venue_brand_icon(VenueId::Hyperliquid),
        IconName::BrandHyperliquid
    );
}

#[derive(Clone, Debug)]
struct SynthRow {
    venue_idx: usize,
    base_idx: usize,
    quote_kind: u8,
    status_active: bool,
    open: u64,
    last: u64,
    quote_vol: Option<i64>,
}

fn synth_row_strategy() -> impl Strategy<Value = SynthRow> {
    (
        0usize..3,
        0usize..42,
        0u8..4,
        any::<bool>(),
        prop_oneof![Just(0u64), 1u64..50_000],
        1u64..60_000,
        prop_oneof![
            Just(None),
            Just(Some(0i64)),
            Just(Some(-50i64)),
            (1i64..10_000_000).prop_map(Some),
        ],
    )
        .prop_map(
            |(venue_idx, base_idx, quote_kind, status_active, open, last, quote_vol)| SynthRow {
                venue_idx,
                base_idx,
                quote_kind,
                status_active,
                open,
                last,
                quote_vol,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn prop_parse_and_combine_invariants(
        rows in prop::collection::vec(synth_row_strategy(), 1..120),
        sel_mask in 1u8..8,
    ) {
        let venues = [VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid];
        let routes = [
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        ];
        let mut answers: [Vec<RouteTickerAnswer>; 3] = [
            vec![RouteTickerAnswer { listings: Vec::new(), tickers: Vec::new() }],
            vec![RouteTickerAnswer { listings: Vec::new(), tickers: Vec::new() }],
            vec![RouteTickerAnswer { listings: Vec::new(), tickers: Vec::new() }],
        ];
        for (idx, row) in rows.into_iter().enumerate() {
            let base = if row.base_idx == 40 {
                "USDT"
            } else if row.base_idx == 41 {
                "EUR"
            } else {
                ""
            };
            let base_str = if base.is_empty() {
                format!("A{:02}", row.base_idx)
            } else {
                base.to_owned()
            };
            let quote = match row.quote_kind {
                0 => "USDT",
                1 => "USDC",
                2 => "FDUSD",
                _ => "BTC",
            };
            let mut info = spot_entry(
                &routes[row.venue_idx],
                &base_str,
                quote,
                &format!("{base_str}{quote}_{idx}"),
            );
            if !row.status_active {
                info.status = ListingStatus::Settled;
            }
            let t = make_ticker_dec(
                info.key.clone(),
                Some(idx as i64),
                Decimal::from(row.open),
                Decimal::from(row.last),
                row.quote_vol.map(Decimal::from),
            );
            answers[row.venue_idx][0].listings.push(info);
            answers[row.venue_idx][0].tickers.push(t);
        }

        let mut selected = Vec::new();
        let mut snaps = Vec::new();
        for i in 0..3 {
            if (sel_mask & (1 << i)) != 0 {
                selected.push(venues[i]);
                let snap = parse_venue_spot_snapshot(venues[i], answers[i].clone()).expect("parse");
                snaps.push(Arc::new(snap));
            }
        }

        let tiles = combine_venue_snapshots(&selected, &snaps).expect("combine");
        prop_assert!(tiles.len() <= MAX_TILE_LIMIT);

        for pair in tiles.windows(2) {
            prop_assert!(pair[0].total_notional >= pair[1].total_notional);
            if pair[0].total_notional == pair[1].total_notional {
                prop_assert!(pair[0].base_label < pair[1].base_label);
            }
        }
        for tile in tiles.iter() {
            prop_assert!(!is_excluded_base(&tile.base_label));
            prop_assert!(tile.total_notional > Decimal::ZERO);
            prop_assert!(tile.notional_weight.is_finite() && tile.notional_weight > 0.0 && tile.notional_weight <= 1.0);
            prop_assert_eq!(tile.venues.len(), selected.len());
            let mut sum = Decimal::ZERO;
            for vb in &tile.venues {
                let expected_sub = vb.usdt_notional.unwrap_or(Decimal::ZERO)
                    + vb.usdc_notional.unwrap_or(Decimal::ZERO);
                prop_assert_eq!(vb.subtotal, expected_sub);
                sum += vb.subtotal;
            }
            prop_assert_eq!(sum, tile.total_notional);
            for vp in tile.venues.windows(2) {
                prop_assert!(vp[0].subtotal >= vp[1].subtotal);
                if vp[0].subtotal == vp[1].subtotal {
                    prop_assert!(vp[0].venue < vp[1].venue);
                }
            }
        }
    }

    #[test]
    fn prop_formatters_never_panic(
        val in 0u64..1_000_000_000_000u64,
        ms in -10_000i64..10_000_000i64,
    ) {
        let dec_val = Decimal::from(val);
        let grouped = format_integer_grouped(dec_val);
        let compact = format_compact_notional(dec_val);
        let cd = format_countdown(ms);
        prop_assert!(!grouped.is_empty());
        prop_assert!(!compact.is_empty());
        prop_assert!(!cd.is_empty());
    }
}
