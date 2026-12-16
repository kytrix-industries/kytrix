pub mod config;
pub mod metrics;
pub mod model;
pub mod sync;
pub mod view;
pub mod viewport;
pub mod widget;

pub use crate::{
    config::{
        DEFAULT_TIMEFRAME, LongShortRatioTabConfig, OpenInterestTabConfig, OpenInterestUnit,
        PerpetualStatisticsTabConfig, RatioViewMode, StatisticsViewMode, TIMEFRAMES,
        TakerVolumeTabConfig, TakerVolumeViewMode,
    },
    model::{
        AlignedPriceSeries, FETCH_LIMIT, ListingMeta, MetricKind, PerpetualStatisticsWarm,
        QuantityUnitLabel, StatisticsStore,
    },
    viewport::{
        DEFAULT_VISIBLE_BARS, MIN_VISIBLE_BARS, StatsViewport, StatsXProjection, VisibleRange,
    },
    widget::{
        LongShortAccountRatioMetric, LongShortAccountRatioWidget, OpenInterestMetric,
        OpenInterestWidget, PerpetualStatisticsMetric, PerpetualStatisticsWidget,
        TakerVolumeMetric, TakerVolumeWidget, TopTraderAccountRatioMetric,
        TopTraderAccountRatioWidget, TopTraderPositionRatioMetric, TopTraderPositionRatioWidget,
        base_scene_builds_total, hover_updates_total, toolbar_rebuilds_total,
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
