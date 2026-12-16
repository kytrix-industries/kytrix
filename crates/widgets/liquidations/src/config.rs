use ahash::AHashSet;
use data_core::Decimal;
use market_model::{PositionSide, VenueId};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use widget::prelude::{WidgetConfig, WidgetConfigSchemaVersion};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiquidationsDisplayMode {
    #[default]
    Unified,
    Split,
    ShortsOnly,
    LongsOnly,
}

impl LiquidationsDisplayMode {
    pub const ALL: [Self; 4] = [
        Self::Unified,
        Self::Split,
        Self::ShortsOnly,
        Self::LongsOnly,
    ];

    pub const fn is_split(self) -> bool {
        matches!(self, Self::Split)
    }

    pub const fn side_filter(self) -> Option<PositionSide> {
        match self {
            Self::ShortsOnly => Some(PositionSide::Short),
            Self::LongsOnly => Some(PositionSide::Long),
            Self::Unified | Self::Split => None,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Unified => "widget.liquidations.mode_unified",
            Self::Split => "widget.liquidations.mode_split",
            Self::ShortsOnly => "widget.liquidations.mode_shorts",
            Self::LongsOnly => "widget.liquidations.mode_longs",
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum MinNotionalFilter {
    #[default]
    All,
    N1K,
    N10K,
    N50K,
    N100K,
    N500K,
    N1M,
}

impl MinNotionalFilter {
    pub const ALL: [Self; 7] = [
        Self::All,
        Self::N1K,
        Self::N10K,
        Self::N50K,
        Self::N100K,
        Self::N500K,
        Self::N1M,
    ];

    pub const fn bucket_index(self) -> u8 {
        match self {
            Self::All => 0,
            Self::N1K => 1,
            Self::N10K => 2,
            Self::N50K => 3,
            Self::N100K => 4,
            Self::N500K => 5,
            Self::N1M => 6,
        }
    }

    pub fn bucket_for_notional(notional: Decimal) -> u8 {
        if notional >= Decimal::from(1_000_000u64) {
            6
        } else if notional >= Decimal::from(500_000u64) {
            5
        } else if notional >= Decimal::from(100_000u64) {
            4
        } else if notional >= Decimal::from(50_000u64) {
            3
        } else if notional >= Decimal::from(10_000u64) {
            2
        } else if notional >= Decimal::from(1_000u64) {
            1
        } else {
            0
        }
    }

    pub const fn threshold_u64(self) -> u64 {
        match self {
            Self::All => 0,
            Self::N1K => 1_000,
            Self::N10K => 10_000,
            Self::N50K => 50_000,
            Self::N100K => 100_000,
            Self::N500K => 500_000,
            Self::N1M => 1_000_000,
        }
    }

    pub fn threshold_decimal(self) -> Decimal {
        Decimal::from(self.threshold_u64())
    }

    pub const fn threshold_f64(self) -> f64 {
        self.threshold_u64() as f64
    }

    pub const fn compact_threshold_label(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::N1K => Some("≥$1K"),
            Self::N10K => Some("≥$10K"),
            Self::N50K => Some("≥$50K"),
            Self::N100K => Some("≥$100K"),
            Self::N500K => Some("≥$500K"),
            Self::N1M => Some("≥$1M"),
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AudioMinNotional {
    N50K,
    #[default]
    N100K,
    N500K,
    N1M,
}

impl AudioMinNotional {
    pub const ALL: [Self; 4] = [Self::N50K, Self::N100K, Self::N500K, Self::N1M];

    pub const fn threshold_u64(self) -> u64 {
        match self {
            Self::N50K => 50_000,
            Self::N100K => 100_000,
            Self::N500K => 500_000,
            Self::N1M => 1_000_000,
        }
    }

    pub const fn threshold_f64(self) -> f64 {
        self.threshold_u64() as f64
    }

    pub const fn compact_label(self) -> &'static str {
        match self {
            Self::N50K => "≥$50K",
            Self::N100K => "≥$100K",
            Self::N500K => "≥$500K",
            Self::N1M => "≥$1M",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatsTimeWindow {
    Minute5,
    #[default]
    Minute15,
    Hour1,
    All,
}

impl StatsTimeWindow {
    pub const ALL: [Self; 4] = [Self::Minute5, Self::Minute15, Self::Hour1, Self::All];

    pub const fn duration_ms(self) -> Option<i64> {
        match self {
            Self::Minute5 => Some(300_000),
            Self::Minute15 => Some(900_000),
            Self::Hour1 => Some(3_600_000),
            Self::All => None,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Minute5 => "widget.liquidations.window_5m",
            Self::Minute15 => "widget.liquidations.window_15m",
            Self::Hour1 => "widget.liquidations.window_1h",
            Self::All => "widget.liquidations.window_all",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiquidationsConfig {
    #[serde(default)]
    pub display_mode: LiquidationsDisplayMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_venues: Vec<VenueId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_symbols: Vec<SmolStr>,
    #[serde(default)]
    pub min_notional: MinNotionalFilter,
    #[serde(default)]
    pub stats_window: StatsTimeWindow,
    #[serde(default)]
    pub audio_enabled: bool,
    #[serde(default)]
    pub audio_min_notional: AudioMinNotional,
}

impl LiquidationsConfig {
    pub fn normalize(&mut self) {
        self.selected_venues.sort_unstable();
        self.selected_venues.dedup();
        let mut seen = AHashSet::with_capacity(self.selected_symbols.len());
        self.selected_symbols.retain_mut(|sym| {
            let trimmed = sym.trim();
            if trimmed.is_empty() {
                return false;
            }
            if trimmed.len() != sym.len() {
                *sym = SmolStr::new(trimmed);
            }
            seen.insert(sym.clone())
        });
    }

    pub fn active_filter_count(&self) -> usize {
        usize::from(!self.selected_venues.is_empty())
            + usize::from(self.min_notional != MinNotionalFilter::All)
            + usize::from(!self.selected_symbols.is_empty())
    }

    pub fn has_active_filters(&self) -> bool {
        self.active_filter_count() > 0
    }
}

impl WidgetConfig for LiquidationsConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
