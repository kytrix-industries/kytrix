use app_config::widget::{WidgetConfig, WidgetConfigSchemaVersion};
use market_participants_connector::market::timeframe::StatisticsTimeFrame;
use serde::{Deserialize, Serialize};

pub const TIMEFRAMES: [StatisticsTimeFrame; 9] = [
    StatisticsTimeFrame::Minute5,
    StatisticsTimeFrame::Minute15,
    StatisticsTimeFrame::Minute30,
    StatisticsTimeFrame::Hour1,
    StatisticsTimeFrame::Hour2,
    StatisticsTimeFrame::Hour4,
    StatisticsTimeFrame::Hour6,
    StatisticsTimeFrame::Hour12,
    StatisticsTimeFrame::Day1,
];

pub const DEFAULT_TIMEFRAME: StatisticsTimeFrame = StatisticsTimeFrame::Minute5;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerpetualStatisticsTabConfig {
    #[serde(rename = "timeframe", default = "default_timeframe")]
    pub timeframe: StatisticsTimeFrame,
}

const fn default_timeframe() -> StatisticsTimeFrame {
    DEFAULT_TIMEFRAME
}

impl Default for PerpetualStatisticsTabConfig {
    fn default() -> Self {
        Self {
            timeframe: DEFAULT_TIMEFRAME,
        }
    }
}

impl WidgetConfig for PerpetualStatisticsTabConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

impl PerpetualStatisticsTabConfig {
    pub fn normalize(&mut self) -> bool {
        if TIMEFRAMES.contains(&self.timeframe) {
            return false;
        }
        self.timeframe = DEFAULT_TIMEFRAME;
        true
    }
}
