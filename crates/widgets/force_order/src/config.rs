use data_core::Decimal;
use market_model::{PositionSide, VenueId};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use widget::prelude::{WidgetConfig, WidgetConfigSchemaVersion};

const MAX_COIN_FILTER_LEN: usize = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForceOrderDisplayMode {
    #[default]
    Unified,
    Split,
    ShortsOnly,
    LongsOnly,
}

impl ForceOrderDisplayMode {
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
            Self::Unified => "widget.force_order.mode_unified",
            Self::Split => "widget.force_order.mode_split",
            Self::ShortsOnly => "widget.force_order.mode_shorts",
            Self::LongsOnly => "widget.force_order.mode_longs",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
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
            Self::Minute5 => "widget.force_order.window_5m",
            Self::Minute15 => "widget.force_order.window_15m",
            Self::Hour1 => "widget.force_order.window_1h",
            Self::All => "widget.force_order.window_all",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForceOrderConfig {
    #[serde(default)]
    pub display_mode: ForceOrderDisplayMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_venues: Vec<VenueId>,
    #[serde(default, skip_serializing_if = "SmolStr::is_empty")]
    pub coin_filter: SmolStr,
    #[serde(default)]
    pub min_notional: MinNotionalFilter,
    #[serde(default)]
    pub stats_window: StatsTimeWindow,
    #[serde(default)]
    pub audio_enabled: bool,
    #[serde(default)]
    pub audio_min_notional: AudioMinNotional,
}

impl ForceOrderConfig {
    pub fn normalize(&mut self) {
        self.excluded_venues.sort_unstable();
        self.excluded_venues.dedup();
        if self.coin_filter.len() > MAX_COIN_FILTER_LEN {
            let truncated: String = self
                .coin_filter
                .chars()
                .take(MAX_COIN_FILTER_LEN)
                .collect();
            self.coin_filter = SmolStr::new(truncated);
        }
    }

    pub fn has_active_filters(&self) -> bool {
        !self.excluded_venues.is_empty()
            || !self.coin_filter.trim().is_empty()
            || self.min_notional != MinNotionalFilter::All
    }
}

impl WidgetConfig for ForceOrderConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
