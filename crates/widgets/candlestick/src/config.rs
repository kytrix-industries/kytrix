use app_config::widget::{WidgetConfig, WidgetConfigSchemaVersion};
use market_participants_connector::market::timeframe::{Adjustment, TimeFrame};
use serde::{Deserialize, Serialize};

pub const PERIOD_MIN: u16 = 1;
pub const PERIOD_MAX: u16 = 500;
pub const MAX_INDICATOR_LINES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IndicatorKind {
    Ma,
    Ema,
    Vol,
    Macd,
    Rsi,
    Kdj,
}

impl IndicatorKind {
    pub const ALL: [Self; 6] = [
        Self::Ma,
        Self::Ema,
        Self::Vol,
        Self::Macd,
        Self::Rsi,
        Self::Kdj,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Ma => "widget.candlestick.indicator.ma",
            Self::Ema => "widget.candlestick.indicator.ema",
            Self::Vol => "widget.candlestick.indicator.vol",
            Self::Macd => "widget.candlestick.indicator.macd",
            Self::Rsi => "widget.candlestick.indicator.rsi",
            Self::Kdj => "widget.candlestick.indicator.kdj",
        }
    }

    pub const fn is_main_overlay(self) -> bool {
        matches!(self, Self::Ma | Self::Ema)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndicatorLineConfig {
    #[serde(rename = "period")]
    pub period: u16,
    #[serde(rename = "color_index", default)]
    pub color_index: u8,
}

impl IndicatorLineConfig {
    pub const fn new(period: u16, color_index: u8) -> Self {
        Self {
            period,
            color_index,
        }
    }

    pub fn sanitize(&mut self) {
        self.period = clamp_period(self.period);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineSeriesIndicatorConfig {
    #[serde(rename = "enabled")]
    pub enabled: bool,
    #[serde(rename = "lines")]
    pub lines: Vec<IndicatorLineConfig>,
}

impl LineSeriesIndicatorConfig {
    pub fn sanitize(&mut self, fallback_period: u16, fallback_color: u8) {
        if self.lines.is_empty() {
            self.lines
                .push(IndicatorLineConfig::new(fallback_period, fallback_color));
        }
        if self.lines.len() > MAX_INDICATOR_LINES {
            self.lines.truncate(MAX_INDICATOR_LINES);
        }
        for line in &mut self.lines {
            line.sanitize();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeIndicatorConfig {
    #[serde(rename = "enabled")]
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacdIndicatorConfig {
    #[serde(rename = "enabled", default)]
    pub enabled: bool,
    #[serde(rename = "short_period", default = "default_macd_short")]
    pub short_period: u16,
    #[serde(rename = "long_period", default = "default_macd_long")]
    pub long_period: u16,
    #[serde(rename = "signal_period", default = "default_macd_signal")]
    pub signal_period: u16,
    #[serde(rename = "dif", default = "default_true")]
    pub dif: bool,
    #[serde(rename = "dea", default = "default_true")]
    pub dea: bool,
}

impl Default for MacdIndicatorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            short_period: 12,
            long_period: 26,
            signal_period: 9,
            dif: true,
            dea: true,
        }
    }
}

impl MacdIndicatorConfig {
    pub fn sanitize(&mut self) {
        self.short_period = clamp_period(self.short_period);
        self.long_period = clamp_period(self.long_period);
        self.signal_period = clamp_period(self.signal_period);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdjIndicatorConfig {
    #[serde(rename = "enabled", default)]
    pub enabled: bool,
    #[serde(rename = "period", default = "default_kdj_period")]
    pub period: u16,
    #[serde(rename = "smoothing_1", default = "default_kdj_smoothing")]
    pub smoothing_1: u16,
    #[serde(rename = "smoothing_2", default = "default_kdj_smoothing")]
    pub smoothing_2: u16,
    #[serde(rename = "k", default = "default_true")]
    pub k: bool,
    #[serde(rename = "d", default = "default_true")]
    pub d: bool,
    #[serde(rename = "j", default = "default_true")]
    pub j: bool,
}

impl Default for KdjIndicatorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            period: 9,
            smoothing_1: 3,
            smoothing_2: 3,
            k: true,
            d: true,
            j: true,
        }
    }
}

impl KdjIndicatorConfig {
    pub fn sanitize(&mut self) {
        self.period = clamp_period(self.period);
        self.smoothing_1 = clamp_period(self.smoothing_1);
        self.smoothing_2 = clamp_period(self.smoothing_2);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandlestickIndicatorConfig {
    #[serde(rename = "ma", default = "default_ma")]
    pub ma: LineSeriesIndicatorConfig,
    #[serde(rename = "ema", default = "default_ema")]
    pub ema: LineSeriesIndicatorConfig,
    #[serde(rename = "vol", default = "default_vol")]
    pub vol: VolumeIndicatorConfig,
    #[serde(rename = "macd", default)]
    pub macd: MacdIndicatorConfig,
    #[serde(rename = "rsi", default = "default_rsi")]
    pub rsi: LineSeriesIndicatorConfig,
    #[serde(rename = "kdj", default)]
    pub kdj: KdjIndicatorConfig,
}

impl Default for CandlestickIndicatorConfig {
    fn default() -> Self {
        Self {
            ma: default_ma(),
            ema: default_ema(),
            vol: default_vol(),
            macd: MacdIndicatorConfig::default(),
            rsi: default_rsi(),
            kdj: KdjIndicatorConfig::default(),
        }
    }
}

impl CandlestickIndicatorConfig {
    pub fn sanitize(&mut self) {
        self.ma.sanitize(5, 0);
        self.ema.sanitize(12, 3);
        self.macd.sanitize();
        self.rsi.sanitize(6, 0);
        self.kdj.sanitize();
    }

    pub fn is_enabled(&self, kind: IndicatorKind) -> bool {
        match kind {
            IndicatorKind::Ma => self.ma.enabled,
            IndicatorKind::Ema => self.ema.enabled,
            IndicatorKind::Vol => self.vol.enabled,
            IndicatorKind::Macd => self.macd.enabled,
            IndicatorKind::Rsi => self.rsi.enabled,
            IndicatorKind::Kdj => self.kdj.enabled,
        }
    }

    pub fn toggle(&mut self, kind: IndicatorKind) {
        match kind {
            IndicatorKind::Ma => self.ma.enabled = !self.ma.enabled,
            IndicatorKind::Ema => self.ema.enabled = !self.ema.enabled,
            IndicatorKind::Vol => self.vol.enabled = !self.vol.enabled,
            IndicatorKind::Macd => self.macd.enabled = !self.macd.enabled,
            IndicatorKind::Rsi => self.rsi.enabled = !self.rsi.enabled,
            IndicatorKind::Kdj => self.kdj.enabled = !self.kdj.enabled,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandlestickTabConfig {
    #[serde(rename = "timeframe", default = "default_timeframe")]
    pub timeframe: TimeFrame,
    #[serde(rename = "adjustment", default)]
    pub adjustment: Adjustment,
    #[serde(rename = "indicator", default)]
    pub indicator: CandlestickIndicatorConfig,
}

impl Default for CandlestickTabConfig {
    fn default() -> Self {
        Self {
            timeframe: TimeFrame::Minute1,
            adjustment: Adjustment::None,
            indicator: CandlestickIndicatorConfig::default(),
        }
    }
}

impl CandlestickTabConfig {
    pub fn sanitize(&mut self) {
        self.indicator.sanitize();
    }

    pub fn sanitize_for_route(
        &mut self,
        supported_timeframes: &[TimeFrame],
        supported_adjustments: &[Adjustment],
    ) -> bool {
        let before = self.clone();
        self.sanitize();
        if !supported_timeframes.is_empty() && !supported_timeframes.contains(&self.timeframe) {
            self.timeframe = if supported_timeframes.contains(&TimeFrame::Minute1) {
                TimeFrame::Minute1
            } else {
                supported_timeframes[0]
            };
        }
        if !supported_adjustments.is_empty() && !supported_adjustments.contains(&self.adjustment) {
            self.adjustment = if supported_adjustments.contains(&Adjustment::None) {
                Adjustment::None
            } else {
                supported_adjustments[0]
            };
        }
        *self != before
    }
}

impl WidgetConfig for CandlestickTabConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

pub const fn clamp_period(period: u16) -> u16 {
    if period < PERIOD_MIN {
        PERIOD_MIN
    } else if period > PERIOD_MAX {
        PERIOD_MAX
    } else {
        period
    }
}

const fn default_timeframe() -> TimeFrame {
    TimeFrame::Minute1
}

const fn default_true() -> bool {
    true
}

const fn default_macd_short() -> u16 {
    12
}

const fn default_macd_long() -> u16 {
    26
}

const fn default_macd_signal() -> u16 {
    9
}

const fn default_kdj_period() -> u16 {
    9
}

const fn default_kdj_smoothing() -> u16 {
    3
}

fn default_ma() -> LineSeriesIndicatorConfig {
    LineSeriesIndicatorConfig {
        enabled: true,
        lines: vec![
            IndicatorLineConfig::new(5, 0),
            IndicatorLineConfig::new(10, 1),
            IndicatorLineConfig::new(20, 2),
        ],
    }
}

fn default_ema() -> LineSeriesIndicatorConfig {
    LineSeriesIndicatorConfig {
        enabled: false,
        lines: vec![IndicatorLineConfig::new(12, 3)],
    }
}

const fn default_vol() -> VolumeIndicatorConfig {
    VolumeIndicatorConfig { enabled: true }
}

fn default_rsi() -> LineSeriesIndicatorConfig {
    LineSeriesIndicatorConfig {
        enabled: false,
        lines: vec![
            IndicatorLineConfig::new(6, 0),
            IndicatorLineConfig::new(12, 1),
            IndicatorLineConfig::new(24, 2),
        ],
    }
}
