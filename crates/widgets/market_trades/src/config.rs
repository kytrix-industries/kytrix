use data_core::decimal::Decimal;
use market_model::market::TradeSide;
use serde::{Deserialize, Serialize};
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketTradesDisplayMode {
    #[default]
    Unified,
    Split,
    BuysOnly,
    SellsOnly,
}

impl MarketTradesDisplayMode {
    pub const ALL: [Self; 4] = [Self::Unified, Self::Split, Self::BuysOnly, Self::SellsOnly];

    pub const fn is_split(self) -> bool {
        matches!(self, Self::Split)
    }

    pub const fn side_filter(self) -> Option<TradeSide> {
        match self {
            Self::BuysOnly => Some(TradeSide::Buy),
            Self::SellsOnly => Some(TradeSide::Sell),
            Self::Unified | Self::Split => None,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Unified => "widget.market_trades.mode_unified",
            Self::Split => "widget.market_trades.mode_split",
            Self::BuysOnly => "widget.market_trades.mode_buys",
            Self::SellsOnly => "widget.market_trades.mode_sells",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MinNotionalFilter {
    #[default]
    All,
    N100,
    N1K,
    N10K,
    N50K,
    N100K,
}

impl MinNotionalFilter {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::N100,
        Self::N1K,
        Self::N10K,
        Self::N50K,
        Self::N100K,
    ];

    pub const fn threshold_u64(self) -> u64 {
        match self {
            Self::All => 0,
            Self::N100 => 100,
            Self::N1K => 1_000,
            Self::N10K => 10_000,
            Self::N50K => 50_000,
            Self::N100K => 100_000,
        }
    }

    pub fn threshold_decimal(self) -> Decimal {
        Decimal::from(self.threshold_u64())
    }

    pub const fn key_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::N100 => "100",
            Self::N1K => "1k",
            Self::N10K => "10k",
            Self::N50K => "50k",
            Self::N100K => "100k",
        }
    }

    pub const fn compact_threshold_label(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::N100 => Some("≥100"),
            Self::N1K => Some("≥1K"),
            Self::N10K => Some("≥10K"),
            Self::N50K => Some("≥50K"),
            Self::N100K => Some("≥100K"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketTradesTabConfig {
    #[serde(rename = "display_mode", default)]
    pub display_mode: MarketTradesDisplayMode,
    #[serde(rename = "aggregate_trades", default)]
    pub aggregate_trades: bool,
    #[serde(rename = "min_notional", default)]
    pub min_notional: MinNotionalFilter,
}

impl WidgetConfig for MarketTradesTabConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
