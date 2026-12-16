use std::fmt::Debug;

use market_model::StatisticsTimeFrame;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use widget::prelude::{WidgetConfig, WidgetConfigSchemaVersion};

pub const TIMEFRAMES: [StatisticsTimeFrame; 9] = StatisticsTimeFrame::ALL;

pub const DEFAULT_TIMEFRAME: StatisticsTimeFrame = StatisticsTimeFrame::Minute5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenInterestUnit {
    #[default]
    Coin,
    Usd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RatioViewMode {
    #[default]
    Ratio,
    Share,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakerVolumeViewMode {
    #[default]
    Volume,
    DeltaCvd,
}

pub trait StatisticsViewMode:
    Clone + Copy + Debug + Default + PartialEq + Eq + Serialize + DeserializeOwned + 'static
{
    fn index(self) -> usize;
    fn from_index(idx: usize) -> Option<Self>;
    fn option_label_keys() -> [&'static str; 2];
}

impl StatisticsViewMode for OpenInterestUnit {
    fn index(self) -> usize {
        match self {
            Self::Coin => 0,
            Self::Usd => 1,
        }
    }

    fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Coin),
            1 => Some(Self::Usd),
            _ => None,
        }
    }

    fn option_label_keys() -> [&'static str; 2] {
        [
            "widget.perpetual_statistics.unit_coin",
            "widget.perpetual_statistics.unit_usd",
        ]
    }
}

impl StatisticsViewMode for RatioViewMode {
    fn index(self) -> usize {
        match self {
            Self::Ratio => 0,
            Self::Share => 1,
        }
    }

    fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Ratio),
            1 => Some(Self::Share),
            _ => None,
        }
    }

    fn option_label_keys() -> [&'static str; 2] {
        [
            "widget.perpetual_statistics.mode_ratio",
            "widget.perpetual_statistics.mode_share",
        ]
    }
}

impl StatisticsViewMode for TakerVolumeViewMode {
    fn index(self) -> usize {
        match self {
            Self::Volume => 0,
            Self::DeltaCvd => 1,
        }
    }

    fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Volume),
            1 => Some(Self::DeltaCvd),
            _ => None,
        }
    }

    fn option_label_keys() -> [&'static str; 2] {
        [
            "widget.perpetual_statistics.mode_volume",
            "widget.perpetual_statistics.mode_delta_cvd",
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(bound(serialize = "Mode: Serialize", deserialize = "Mode: DeserializeOwned"))]
pub struct PerpetualStatisticsTabConfig<Mode: StatisticsViewMode> {
    #[serde(rename = "timeframe", default = "default_timeframe")]
    pub timeframe: StatisticsTimeFrame,
    #[serde(rename = "mode", default)]
    pub mode: Mode,
    #[serde(rename = "show_price_overlay", default)]
    pub show_price_overlay: bool,
}

const fn default_timeframe() -> StatisticsTimeFrame {
    DEFAULT_TIMEFRAME
}

impl<Mode: StatisticsViewMode> Default for PerpetualStatisticsTabConfig<Mode> {
    fn default() -> Self {
        Self {
            timeframe: DEFAULT_TIMEFRAME,
            mode: Mode::default(),
            show_price_overlay: false,
        }
    }
}

impl<Mode: StatisticsViewMode> WidgetConfig for PerpetualStatisticsTabConfig<Mode> {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

impl<Mode: StatisticsViewMode> PerpetualStatisticsTabConfig<Mode> {
    pub fn normalize(&mut self) -> bool {
        if TIMEFRAMES.contains(&self.timeframe) {
            return false;
        }
        self.timeframe = DEFAULT_TIMEFRAME;
        true
    }
}

pub type OpenInterestTabConfig = PerpetualStatisticsTabConfig<OpenInterestUnit>;
pub type LongShortRatioTabConfig = PerpetualStatisticsTabConfig<RatioViewMode>;
pub type TakerVolumeTabConfig = PerpetualStatisticsTabConfig<TakerVolumeViewMode>;
