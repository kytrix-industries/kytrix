use market_model::StatisticsTimeFrame;
use serde::{Deserialize, Serialize};
use widget::prelude::{WidgetConfig, WidgetConfigSchemaVersion};

pub const TIMEFRAMES: [StatisticsTimeFrame; 9] = StatisticsTimeFrame::ALL;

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
