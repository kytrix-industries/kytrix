pub mod animator;
pub mod config;
pub mod goto_popover;
pub mod indicators;
pub mod modal;
pub mod overlay;
pub mod scene;
pub mod simd_kernels;
pub mod store;
pub mod time_axis;
pub mod toolbar;
pub mod viewport;
pub mod widget;

pub use crate::{
    animator::{LiveBarAnimator, LiveBarVisual},
    config::{
        CandlestickIndicatorConfig, CandlestickTabConfig, ChartStyle, ChartTimeZone,
        INDICATOR_PALETTE_LEN, IndicatorKind, IndicatorLineConfig, KdjIndicatorConfig,
        LineSeriesIndicatorConfig, MAX_INDICATOR_LINES, MAX_PANES, MAX_SPLITTERS,
        MAX_SUBPLOT_PANES, MacdIndicatorConfig, PERIOD_MAX, PERIOD_MIN, PaneId, PaneWeights,
        PriceScaleMode, SubplotOrder, VolumeIndicatorConfig,
    },
    store::{CandlePoint, CandleStore, CandlestickWarm},
    widget::CandlestickWidget,
};

pub mod view {
    pub use crate::{CandlestickTabConfig as CandlestickConfig, CandlestickWidget};
}
