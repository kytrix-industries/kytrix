pub mod chart;
pub mod config;
pub mod model;
pub mod sync;
pub mod widget;

pub use crate::{
    config::{DEFAULT_TIMEFRAME, PerpetualStatisticsTabConfig, TIMEFRAMES},
    model::{MetricKind, POINT_LIMIT, PerpetualStatisticsWarm},
    widget::{
        LongShortAccountRatioMetric, LongShortAccountRatioWidget, OpenInterestMetric,
        OpenInterestWidget, PerpetualStatisticsMetric, PerpetualStatisticsWidget,
        TakerVolumeMetric, TakerVolumeWidget, TopTraderAccountRatioMetric,
        TopTraderAccountRatioWidget, TopTraderPositionRatioMetric, TopTraderPositionRatioWidget,
    },
};

pub mod open_interest {
    pub use crate::widget::{OpenInterestMetric, OpenInterestWidget};
}

pub mod top_trader_account_ratio {
    pub use crate::widget::{TopTraderAccountRatioMetric, TopTraderAccountRatioWidget};
}

pub mod top_trader_position_ratio {
    pub use crate::widget::{TopTraderPositionRatioMetric, TopTraderPositionRatioWidget};
}

pub mod long_short_account_ratio {
    pub use crate::widget::{LongShortAccountRatioMetric, LongShortAccountRatioWidget};
}

pub mod taker_volume {
    pub use crate::widget::{TakerVolumeMetric, TakerVolumeWidget};
}
