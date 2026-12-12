use market_model::{Adjustment, TimeFrame};
use serde::{Deserialize, Serialize};
use widget::prelude::{WidgetConfig, WidgetConfigSchemaVersion};

pub const PERIOD_MIN: u16 = 1;
pub const PERIOD_MAX: u16 = 500;
pub const MAX_INDICATOR_LINES: usize = 6;
pub const INDICATOR_PALETTE_LEN: usize = 6;
pub const SUBPLOT_WEIGHT_MIN: u16 = 80;
pub const SUBPLOT_WEIGHT_MAX: u16 = 450;
pub const SUBPLOT_WEIGHT_DEFAULT: u16 = 180;
pub const TZ_OFFSET_MIN: i8 = -12;
pub const TZ_OFFSET_MAX: i8 = 14;

pub const QUICK_TIMEFRAMES: [TimeFrame; 9] = [
    TimeFrame::Minute1,
    TimeFrame::Minute5,
    TimeFrame::Minute15,
    TimeFrame::Minute30,
    TimeFrame::Hour1,
    TimeFrame::Hour4,
    TimeFrame::Day1,
    TimeFrame::Week1,
    TimeFrame::Month1,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceScaleMode {
    #[default]
    Linear,
    Percent,
    Log,
}

impl PriceScaleMode {
    pub const ALL: [Self; 3] = [Self::Linear, Self::Percent, Self::Log];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Linear => "widget.candlestick.scale_linear",
            Self::Percent => "widget.candlestick.scale_percent",
            Self::Log => "widget.candlestick.scale_log",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "hours", rename_all = "snake_case")]
pub enum ChartTimeZone {
    #[default]
    Local,
    UtcOffsetHours(i8),
}

impl ChartTimeZone {
    pub fn sanitize(&mut self) {
        if let Self::UtcOffsetHours(hours) = self {
            *hours = (*hours).clamp(TZ_OFFSET_MIN, TZ_OFFSET_MAX);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubplotWeights {
    #[serde(default = "default_subplot_weight")]
    pub vol: u16,
    #[serde(default = "default_subplot_weight")]
    pub macd: u16,
    #[serde(default = "default_subplot_weight")]
    pub rsi: u16,
    #[serde(default = "default_subplot_weight")]
    pub kdj: u16,
}

impl Default for SubplotWeights {
    fn default() -> Self {
        Self {
            vol: SUBPLOT_WEIGHT_DEFAULT,
            macd: SUBPLOT_WEIGHT_DEFAULT,
            rsi: SUBPLOT_WEIGHT_DEFAULT,
            kdj: SUBPLOT_WEIGHT_DEFAULT,
        }
    }
}

impl SubplotWeights {
    pub fn sanitize(&mut self) {
        self.vol = self.vol.clamp(SUBPLOT_WEIGHT_MIN, SUBPLOT_WEIGHT_MAX);
        self.macd = self.macd.clamp(SUBPLOT_WEIGHT_MIN, SUBPLOT_WEIGHT_MAX);
        self.rsi = self.rsi.clamp(SUBPLOT_WEIGHT_MIN, SUBPLOT_WEIGHT_MAX);
        self.kdj = self.kdj.clamp(SUBPLOT_WEIGHT_MIN, SUBPLOT_WEIGHT_MAX);
    }

    pub const fn get(self, kind: IndicatorKind) -> u16 {
        match kind {
            IndicatorKind::Vol => self.vol,
            IndicatorKind::Macd => self.macd,
            IndicatorKind::Rsi => self.rsi,
            IndicatorKind::Kdj => self.kdj,
            IndicatorKind::Ma | IndicatorKind::Ema => SUBPLOT_WEIGHT_DEFAULT,
        }
    }

    pub fn set(&mut self, kind: IndicatorKind, weight: u16) {
        let clamped = weight.clamp(SUBPLOT_WEIGHT_MIN, SUBPLOT_WEIGHT_MAX);
        match kind {
            IndicatorKind::Vol => self.vol = clamped,
            IndicatorKind::Macd => self.macd = clamped,
            IndicatorKind::Rsi => self.rsi = clamped,
            IndicatorKind::Kdj => self.kdj = clamped,
            IndicatorKind::Ma | IndicatorKind::Ema => {}
        }
    }
}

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

    pub const MAIN_OVERLAYS: [Self; 2] = [Self::Ma, Self::Ema];

    pub const SUB_PLOTS: [Self; 4] = [Self::Vol, Self::Macd, Self::Rsi, Self::Kdj];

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

    pub const fn code(self) -> &'static str {
        match self {
            Self::Ma => "MA",
            Self::Ema => "EMA",
            Self::Vol => "VOL",
            Self::Macd => "MACD",
            Self::Rsi => "RSI",
            Self::Kdj => "KDJ",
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
        self.color_index %= INDICATOR_PALETTE_LEN as u8;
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

    pub const fn is_enabled(&self, kind: IndicatorKind) -> bool {
        match kind {
            IndicatorKind::Ma => self.ma.enabled,
            IndicatorKind::Ema => self.ema.enabled,
            IndicatorKind::Vol => self.vol.enabled,
            IndicatorKind::Macd => self.macd.enabled,
            IndicatorKind::Rsi => self.rsi.enabled,
            IndicatorKind::Kdj => self.kdj.enabled,
        }
    }

    pub fn set_enabled(&mut self, kind: IndicatorKind, enabled: bool) {
        match kind {
            IndicatorKind::Ma => self.ma.enabled = enabled,
            IndicatorKind::Ema => self.ema.enabled = enabled,
            IndicatorKind::Vol => self.vol.enabled = enabled,
            IndicatorKind::Macd => self.macd.enabled = enabled,
            IndicatorKind::Rsi => self.rsi.enabled = enabled,
            IndicatorKind::Kdj => self.kdj.enabled = enabled,
        }
    }

    pub fn toggle(&mut self, kind: IndicatorKind) {
        let next = !self.is_enabled(kind);
        self.set_enabled(kind, next);
    }

    pub fn enabled_count(&self) -> usize {
        IndicatorKind::ALL
            .iter()
            .filter(|&&k| self.is_enabled(k))
            .count()
    }

    pub fn enabled_subplots(&self) -> ([IndicatorKind; 4], usize) {
        let mut out = [IndicatorKind::Vol; 4];
        let mut count = 0usize;
        for kind in IndicatorKind::SUB_PLOTS {
            if self.is_enabled(kind) {
                out[count] = kind;
                count += 1;
            }
        }
        (out, count)
    }

    pub fn reset_defaults(&mut self, kind: IndicatorKind) {
        match kind {
            IndicatorKind::Ma => {
                let enabled = self.ma.enabled;
                self.ma = default_ma();
                self.ma.enabled = enabled;
            }
            IndicatorKind::Ema => {
                let enabled = self.ema.enabled;
                self.ema = default_ema();
                self.ema.enabled = enabled;
            }
            IndicatorKind::Vol => {
                self.vol = default_vol();
            }
            IndicatorKind::Macd => {
                let enabled = self.macd.enabled;
                self.macd = MacdIndicatorConfig::default();
                self.macd.enabled = enabled;
            }
            IndicatorKind::Rsi => {
                let enabled = self.rsi.enabled;
                self.rsi = default_rsi();
                self.rsi.enabled = enabled;
            }
            IndicatorKind::Kdj => {
                let enabled = self.kdj.enabled;
                self.kdj = KdjIndicatorConfig::default();
                self.kdj.enabled = enabled;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandlestickTabConfig {
    #[serde(rename = "timeframe", default = "default_timeframe")]
    pub timeframe: TimeFrame,
    #[serde(rename = "adjustment", default)]
    pub adjustment: Adjustment,
    #[serde(rename = "price_scale", default)]
    pub price_scale: PriceScaleMode,
    #[serde(rename = "time_zone", default)]
    pub time_zone: ChartTimeZone,
    #[serde(rename = "subplot_weights", default)]
    pub subplot_weights: SubplotWeights,
    #[serde(rename = "indicator", default)]
    pub indicator: CandlestickIndicatorConfig,
}

impl Default for CandlestickTabConfig {
    fn default() -> Self {
        Self {
            timeframe: TimeFrame::Minute1,
            adjustment: Adjustment::None,
            price_scale: PriceScaleMode::Linear,
            time_zone: ChartTimeZone::Local,
            subplot_weights: SubplotWeights::default(),
            indicator: CandlestickIndicatorConfig::default(),
        }
    }
}

impl CandlestickTabConfig {
    pub fn sanitize(&mut self) {
        self.time_zone.sanitize();
        self.subplot_weights.sanitize();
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

pub fn quick_timeframes_for_route(supported: &[TimeFrame]) -> Vec<TimeFrame> {
    let mut out: Vec<TimeFrame> = QUICK_TIMEFRAMES
        .iter()
        .copied()
        .filter(|tf| supported.contains(tf))
        .collect();
    if out.is_empty() {
        out.extend(supported.iter().take(6).copied());
    }
    out
}

pub const fn timeframe_short_label(timeframe: TimeFrame) -> &'static str {
    match timeframe {
        TimeFrame::Second1 => "1s",
        TimeFrame::Minute1 => "1m",
        TimeFrame::Minute2 => "2m",
        TimeFrame::Minute3 => "3m",
        TimeFrame::Minute5 => "5m",
        TimeFrame::Minute10 => "10m",
        TimeFrame::Minute15 => "15m",
        TimeFrame::Minute20 => "20m",
        TimeFrame::Minute30 => "30m",
        TimeFrame::Minute45 => "45m",
        TimeFrame::Hour1 => "1H",
        TimeFrame::Hour2 => "2H",
        TimeFrame::Hour3 => "3H",
        TimeFrame::Hour4 => "4H",
        TimeFrame::Hour6 => "6H",
        TimeFrame::Hour8 => "8H",
        TimeFrame::Hour12 => "12H",
        TimeFrame::Day1 => "1D",
        TimeFrame::Day2 => "2D",
        TimeFrame::Day3 => "3D",
        TimeFrame::Week1 => "1W",
        TimeFrame::Month1 => "1M",
        TimeFrame::Month3 => "3M",
        TimeFrame::Quarter1 => "1Q",
        TimeFrame::Year1 => "1Y",
    }
}

pub const fn adjustment_label_key(adjustment: Adjustment) -> &'static str {
    match adjustment {
        Adjustment::None => "widget.candlestick.adjust_none",
        Adjustment::Forward => "widget.candlestick.adjust_forward",
    }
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

const fn default_subplot_weight() -> u16 {
    SUBPLOT_WEIGHT_DEFAULT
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
