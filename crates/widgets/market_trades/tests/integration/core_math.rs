use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use market_model::{
    instrument::QuantityKind,
    market::{MarketTrade, TradeSide},
    venue::CapabilityId,
};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::UtcOffset;
use widget::{
    contract::Widget,
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory},
    persistence::{VersionedWidgetConfig, WidgetConfigSchemaVersion, decode_or_default},
};
use widget_market_trades::{
    config::{MarketTradesDisplayMode, MarketTradesTabConfig, MinNotionalFilter},
    engine::{
        DisplayRow, ListingDisplayMeta, ListingPrecision, MAX_RAW_TRADES, QuantityUnitLabel,
        StreamLane, TradeEngine, format_trade_time_ms, format_trade_time_sec,
    },
    flash::{
        FlashCandidate, FlashReconcileFlags, NORMAL_FLASH_PEAK_OPACITY, SlotFlashAction,
        TradeFlashTracker,
    },
    widget::MarketTradesWidget,
};

fn dec(raw: &str) -> Decimal {
    parse_decimal(raw).expect("valid decimal")
}

fn make_trade(id: u64, price: &str, qty: &str, side: TradeSide, timestamp: i64) -> MarketTrade {
    MarketTrade {
        id,
        timestamp: UnixMillis::new(timestamp).expect("valid timestamp"),
        side,
        price: dec(price),
        quantity: dec(qty),
    }
}

#[test]
fn descriptor_config_roundtrip_and_legacy_fallback() {
    let desc = MarketTradesWidget::DESCRIPTOR;
    assert_eq!(desc.id.as_str(), "kytrix.market_trades");
    assert_eq!(desc.display_name_key, "widget.names.market_trades");
    assert_eq!(desc.category, WidgetCategory::Market);
    assert_eq!(desc.icon, ui::kit::icon::IconName::Activity);
    assert_eq!(desc.config_schema_version, WidgetConfigSchemaVersion::V1);
    assert_eq!(desc.min_size.width.value(), 260.0);
    assert_eq!(desc.min_size.height.value(), 220.0);
    assert_eq!(
        desc.instrument_role,
        InstrumentRole::Follow(InstrumentCapabilitySpec::new(CapabilityId::MarketTrade))
    );

    let cfg = MarketTradesTabConfig {
        display_mode: MarketTradesDisplayMode::Split,
        aggregate_trades: true,
        min_notional: MinNotionalFilter::N10K,
    };
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode config");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::V1);
    let decoded: MarketTradesTabConfig = encoded.decode().expect("decode config");
    assert_eq!(decoded, cfg);

    let legacy = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::V1,
        payload: "null".to_owned(),
    };
    let fallback: MarketTradesTabConfig = decode_or_default(Some(legacy));
    assert_eq!(fallback, MarketTradesTabConfig::default());
}

#[test]
fn engine_ring_cap_dedup_exact_ratios_aggregation_and_time_formatting() {
    let meta = ListingDisplayMeta {
        precision: ListingPrecision {
            price_decimals: 2,
            qty_decimals: 3,
        },
        quote_label: Some(SmolStr::new_static("USDT")),
        quantity_unit: QuantityUnitLabel::Asset(SmolStr::new_static("BTC")),
        quantity_kind: QuantityKind::BaseUnits,
        contract_size: None,
    };

    let mut engine = TradeEngine::new();
    let mut history = Vec::with_capacity(MAX_RAW_TRADES + 20);
    for i in 1..=(MAX_RAW_TRADES as u64 + 20) {
        let side = if i.is_multiple_of(4) {
            TradeSide::Sell
        } else {
            TradeSide::Buy
        };
        history.push(make_trade(
            i,
            "100.00",
            "1.000",
            side,
            1_700_000_000_000 + i as i64 * 100,
        ));
    }
    engine.replace_with_history_and_live(&history, &[], Some(&meta));
    assert_eq!(engine.raw_len(), MAX_RAW_TRADES);
    let (buy_r, sell_r) = engine.buy_sell_ratios();
    assert!((buy_r - 0.75).abs() < 0.01);
    assert!((sell_r - 0.25).abs() < 0.01);

    let rebuilds_before = engine.projection_rebuild_count();
    let mut flash = Vec::new();
    let live_id = MAX_RAW_TRADES as u64 + 21;
    let out = engine.ingest_live_batch(
        &[make_trade(
            live_id,
            "101.00",
            "1.000",
            TradeSide::Sell,
            1_700_005_000_000,
        )],
        Some(&meta),
        &mut flash,
    );
    assert!(out.changed);
    assert_eq!(engine.raw_len(), MAX_RAW_TRADES);
    assert_eq!(
        engine.projection_rebuild_count(),
        rebuilds_before,
        "monotonic live push must stay O(1) without full projection rebuild"
    );

    let mut agg_live = TradeEngine::new();
    agg_live.set_projection_config(true, MinNotionalFilter::N10K);
    let fills: Vec<MarketTrade> = (1..=6_u64)
        .map(|i| {
            make_trade(
                i,
                "1000.00",
                "2.000",
                TradeSide::Buy,
                1_700_000_000_000 + i as i64 * 20,
            )
        })
        .collect();
    for fill in &fills[..4] {
        let o = agg_live.ingest_live_batch(std::slice::from_ref(fill), Some(&meta), &mut flash);
        assert!(o.changed);
        assert_eq!(agg_live.unified_rows().len(), 0);
    }
    let fifth =
        agg_live.ingest_live_batch(std::slice::from_ref(&fills[4]), Some(&meta), &mut flash);
    assert_eq!(fifth.unified.inserted_front, 1);
    assert_eq!(agg_live.unified_rows().len(), 1);
    assert_eq!(agg_live.unified_rows()[0].fill_count, 5);
    assert_eq!(agg_live.unified_rows()[0].quantity, dec("10.000"));
    assert_eq!(agg_live.unified_rows()[0].notional, dec("10000.00000"));

    let sixth =
        agg_live.ingest_live_batch(std::slice::from_ref(&fills[5]), Some(&meta), &mut flash);
    assert_eq!(sixth.unified.inserted_front, 0);
    assert_eq!(agg_live.unified_rows().len(), 1);
    assert_eq!(agg_live.unified_rows()[0].fill_count, 6);
    assert_eq!(agg_live.unified_rows()[0].quantity, dec("12.000"));

    let mut agg_rebuilt = TradeEngine::new();
    agg_rebuilt.set_projection_config(true, MinNotionalFilter::N10K);
    agg_rebuilt.replace_with_history_and_live(&fills, &[], Some(&meta));
    assert_eq!(
        agg_rebuilt.unified_rows().len(),
        agg_live.unified_rows().len()
    );
    assert_eq!(agg_rebuilt.unified_rows()[0], agg_live.unified_rows()[0]);

    let utc0 = UtcOffset::UTC;
    let utc8 = UtcOffset::from_hms(8, 0, 0).expect("utc+8");
    let ts = UnixMillis::new(1_700_000_000_456).expect("ts");
    assert_eq!(format_trade_time_ms(ts, utc0).as_str(), "22:13:20.456");
    assert_eq!(format_trade_time_ms(ts, utc8).as_str(), "06:13:20.456");
    assert_eq!(format_trade_time_sec(ts, utc8).as_str(), "06:13:20");
    assert_eq!(
        format_trade_time_ms(UnixMillis::new(i64::MAX).expect("max"), utc0).as_str(),
        "--:--:--.---"
    );
    assert_eq!(
        format_trade_time_sec(UnixMillis::new(i64::MAX).expect("max"), utc0).as_str(),
        "--:--:--"
    );
}

#[test]
fn flash_tracker_burst_attenuation() {
    let mut tracker = TradeFlashTracker::new();
    let mut actions = Vec::new();
    let mut now_s = 1.0_f64;
    for i in 1..=25_u64 {
        now_s += 0.01;
        let row = DisplayRow {
            key: i,
            latest_id: i,
            timestamp: UnixMillis::new(1_700_000_000_000 + i as i64 * 10).expect("ts"),
            oldest_timestamp: UnixMillis::new(1_700_000_000_000 + i as i64 * 10).expect("ts"),
            side: TradeSide::Buy,
            price: dec("68000.00"),
            quantity: dec("1.000"),
            notional: dec("68000.00"),
            fill_count: 1,
            qty_f64: 1.0,
        };
        tracker.reconcile_lane(
            StreamLane::Primary,
            &[row],
            &[None],
            &[FlashCandidate {
                key: i,
                is_buy: true,
                is_whale: false,
            }],
            FlashReconcileFlags {
                now_s,
                allow_trigger: true,
                reduce_motion: false,
                side_filter: None,
            },
            &mut actions,
        );
    }
    assert!(tracker.attenuated_triggers_total() > 0);
    if let Some(SlotFlashAction::TriggerFresh { peak_opacity, .. }) = actions.first().copied() {
        assert!(peak_opacity < NORMAL_FLASH_PEAK_OPACITY);
    } else {
        panic!("expected attenuated TriggerFresh");
    }
}

proptest! {
    #[test]
    fn prop_trade_engine_capacity_ordering_and_filter_invariants(
        specs in prop::collection::vec(
            (1u64..10_000, 1i64..10_000, 1i64..10_000, any::<bool>(), 0i64..5_000),
            1..80
        ),
        aggregate in any::<bool>(),
        filter_idx in 0usize..6,
    ) {
        let meta = ListingDisplayMeta {
            precision: ListingPrecision {
                price_decimals: 2,
                qty_decimals: 3,
            },
            quote_label: Some(SmolStr::new_static("USDT")),
            quantity_unit: QuantityUnitLabel::Asset(SmolStr::new_static("BTC")),
            quantity_kind: QuantityKind::BaseUnits,
            contract_size: None,
        };
        let filter = MinNotionalFilter::ALL[filter_idx];
        let trades: Vec<MarketTrade> = specs
            .iter()
            .map(|&(id, price_ticks, qty_ticks, is_buy, ts_off)| MarketTrade {
                id,
                timestamp: UnixMillis::new(1_700_000_000_000 + ts_off).expect("ts"),
                side: if is_buy { TradeSide::Buy } else { TradeSide::Sell },
                price: Decimal::new(price_ticks * 100, 2),
                quantity: Decimal::new(qty_ticks, 3),
            })
            .collect();
        let mut engine = TradeEngine::new();
        engine.set_projection_config(aggregate, filter);
        engine.replace_with_history_and_live(&trades, &[], Some(&meta));

        prop_assert!(engine.raw_len() <= MAX_RAW_TRADES);
        let (buy_r, sell_r) = engine.buy_sell_ratios();
        prop_assert!((0.0..=1.0).contains(&buy_r) && (0.0..=1.0).contains(&sell_r));
        prop_assert!((buy_r + sell_r - 1.0).abs() < 1e-4);

        let min_notional = filter.threshold_decimal();
        for row in engine.unified_rows() {
            prop_assert!(row.notional >= min_notional);
            prop_assert!(row.fill_count >= 1);
            prop_assert!(row.quantity > Decimal::ZERO);
        }
        let rows: Vec<_> = engine.unified_rows().iter().copied().collect();
        for pair in rows.windows(2) {
            prop_assert!(
                (pair[0].timestamp, pair[0].latest_id) >= (pair[1].timestamp, pair[1].latest_id)
            );
        }
    }

    #[test]
    fn prop_format_trade_time_never_panics(
        ts_ms in 0i64..=i64::MAX,
        offset_hours in -12i8..=14i8,
    ) {
        let ts = UnixMillis::new(ts_ms).expect("unix millis");
        let offset = UtcOffset::from_hms(offset_hours, 0, 0).expect("offset");
        let ms_text = format_trade_time_ms(ts, offset);
        let sec_text = format_trade_time_sec(ts, offset);
        prop_assert!(!ms_text.is_empty());
        prop_assert!(!sec_text.is_empty());
    }
}
