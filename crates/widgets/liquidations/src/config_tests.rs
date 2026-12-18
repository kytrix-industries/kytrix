use market_model::venue::VenueId;
use smol_str::SmolStr;

use super::config::*;

#[test]
fn normalize_venues_and_symbols_preserves_newest_first_order() {
    let mut cfg = LiquidationsConfig {
        selected_venues: vec![VenueId::Okx, VenueId::Binance, VenueId::Okx],
        selected_symbols: vec![
            SmolStr::new_static("  ETH/USDT:USDT "),
            SmolStr::new_static("   "),
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("ETH/USDT:USDT"),
            SmolStr::new_static("SOL/USDC:USDC"),
            SmolStr::new_static(" BTC/USDT:USDT"),
        ],
        min_notional: MinNotionalFilter::N10K,
        ..LiquidationsConfig::default()
    };
    cfg.normalize();

    assert_eq!(cfg.selected_venues, vec![VenueId::Binance, VenueId::Okx]);
    assert_eq!(
        cfg.selected_symbols,
        vec![
            SmolStr::new_static("ETH/USDT:USDT"),
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("SOL/USDC:USDC"),
        ]
    );
    assert_eq!(cfg.active_filter_count(), 3);
    assert!(cfg.has_active_filters());
}

#[test]
fn active_filter_count_and_serde_ignore_legacy_fields() {
    let mut cfg = LiquidationsConfig::default();
    assert_eq!(cfg.active_filter_count(), 0);
    assert!(!cfg.has_active_filters());

    cfg.selected_venues.push(VenueId::Binance);
    assert_eq!(cfg.active_filter_count(), 1);

    cfg.min_notional = MinNotionalFilter::N1K;
    assert_eq!(cfg.active_filter_count(), 2);

    cfg.selected_symbols
        .push(SmolStr::new_static("BTC/USDT:USDT"));
    assert_eq!(cfg.active_filter_count(), 3);

    let json = serde_json::to_string(&cfg).expect("serialize");
    let decoded: LiquidationsConfig = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(decoded, cfg);

    let legacy_json =
        r#"{"excluded_venues":["okx"],"coin_filter":"BTC,ETH","min_notional":"n50_k"}"#;
    let from_legacy: LiquidationsConfig =
        serde_json::from_str(legacy_json).expect("deserialize legacy");
    assert!(from_legacy.selected_venues.is_empty());
    assert!(from_legacy.selected_symbols.is_empty());
    assert_eq!(from_legacy.min_notional, MinNotionalFilter::N50K);
    assert_eq!(from_legacy.active_filter_count(), 1);
}
