use market_model::market::{Adjustment, TimeFrame};
use serde::{Deserialize, Serialize};
use smol_str::{SmolStr, format_smolstr};
use ui::kit::icon::IconName;
use widget::{
    persistence::{WidgetConfig, WidgetConfigSchemaVersion},
    services::LanguageState,
};

pub const PERIOD_MIN: u16 = 1;
pub const PERIOD_MAX: u16 = 500;
pub const MAX_INDICATOR_LINES: usize = 6;
pub const INDICATOR_PALETTE_LEN: usize = 6;
pub const MAX_PANES: usize = 5;
pub const MAX_SUBPLOT_PANES: usize = 4;
pub const MAX_SPLITTERS: usize = MAX_PANES - 1;
pub const PANE_WEIGHT_MIN: u32 = 100;
pub const PANE_WEIGHT_MAX: u32 = 100_000;
pub const MAIN_WEIGHT_DEFAULT: u32 = 10_000;
pub const SUB_WEIGHT_DEFAULT: u32 = 2_600;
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
pub enum ChartStyle {
    #[default]
    Candles,
    HollowCandles,
    Bars,
    Line,
    StepLine,
}

impl ChartStyle {
    pub const ALL: [Self; 5] = [
        Self::Candles,
        Self::HollowCandles,
        Self::Bars,
        Self::Line,
        Self::StepLine,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Candles => "widget.candlestick.style.candles",
            Self::HollowCandles => "widget.candlestick.style.hollow_candles",
            Self::Bars => "widget.candlestick.style.ohlc_bars",
            Self::Line => "widget.candlestick.style.line",
            Self::StepLine => "widget.candlestick.style.step_line",
        }
    }

    pub const fn icon(self) -> IconName {
        match self {
            Self::Candles => IconName::ChartCandles,
            Self::HollowCandles => IconName::ChartHollowCandles,
            Self::Bars => IconName::ChartOhlcBars,
            Self::Line => IconName::ChartLine,
            Self::StepLine => IconName::ChartStepLine,
        }
    }

    pub const fn uses_close_extrema(self) -> bool {
        matches!(self, Self::Line | Self::StepLine)
    }
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

    pub const SUB_PLOTS: [Self; MAX_SUBPLOT_PANES] = [Self::Vol, Self::Macd, Self::Rsi, Self::Kdj];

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneId {
    Main,
    Vol,
    Macd,
    Rsi,
    Kdj,
}

impl PaneId {
    pub const ALL: [Self; MAX_PANES] = [Self::Main, Self::Vol, Self::Macd, Self::Rsi, Self::Kdj];

    pub const fn index(self) -> usize {
        match self {
            Self::Main => 0,
            Self::Vol => 1,
            Self::Macd => 2,
            Self::Rsi => 3,
            Self::Kdj => 4,
        }
    }

    pub const fn bit(self) -> u8 {
        1u8 << self.index()
    }

    pub const fn from_subplot(kind: IndicatorKind) -> Option<Self> {
        match kind {
            IndicatorKind::Vol => Some(Self::Vol),
            IndicatorKind::Macd => Some(Self::Macd),
            IndicatorKind::Rsi => Some(Self::Rsi),
            IndicatorKind::Kdj => Some(Self::Kdj),
            IndicatorKind::Ma | IndicatorKind::Ema => None,
        }
    }

    pub const fn subplot_kind(self) -> Option<IndicatorKind> {
        match self {
            Self::Main => None,
            Self::Vol => Some(IndicatorKind::Vol),
            Self::Macd => Some(IndicatorKind::Macd),
            Self::Rsi => Some(IndicatorKind::Rsi),
            Self::Kdj => Some(IndicatorKind::Kdj),
        }
    }

    pub const fn is_main(self) -> bool {
        matches!(self, Self::Main)
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::Main => "MAIN",
            Self::Vol => "VOL",
            Self::Macd => "MACD",
            Self::Rsi => "RSI",
            Self::Kdj => "KDJ",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneWeights {
    #[serde(default = "default_main_weight")]
    pub main: u32,
    #[serde(default = "default_sub_weight")]
    pub vol: u32,
    #[serde(default = "default_sub_weight")]
    pub macd: u32,
    #[serde(default = "default_sub_weight")]
    pub rsi: u32,
    #[serde(default = "default_sub_weight")]
    pub kdj: u32,
}

impl Default for PaneWeights {
    fn default() -> Self {
        Self {
            main: MAIN_WEIGHT_DEFAULT,
            vol: SUB_WEIGHT_DEFAULT,
            macd: SUB_WEIGHT_DEFAULT,
            rsi: SUB_WEIGHT_DEFAULT,
            kdj: SUB_WEIGHT_DEFAULT,
        }
    }
}

impl PaneWeights {
    pub fn sanitize(&mut self) {
        self.main = self.main.clamp(PANE_WEIGHT_MIN, PANE_WEIGHT_MAX);
        self.vol = self.vol.clamp(PANE_WEIGHT_MIN, PANE_WEIGHT_MAX);
        self.macd = self.macd.clamp(PANE_WEIGHT_MIN, PANE_WEIGHT_MAX);
        self.rsi = self.rsi.clamp(PANE_WEIGHT_MIN, PANE_WEIGHT_MAX);
        self.kdj = self.kdj.clamp(PANE_WEIGHT_MIN, PANE_WEIGHT_MAX);
    }

    pub const fn get(self, pane: PaneId) -> u32 {
        match pane {
            PaneId::Main => self.main,
            PaneId::Vol => self.vol,
            PaneId::Macd => self.macd,
            PaneId::Rsi => self.rsi,
            PaneId::Kdj => self.kdj,
        }
    }

    pub fn set(&mut self, pane: PaneId, weight: u32) {
        let clamped = weight.clamp(PANE_WEIGHT_MIN, PANE_WEIGHT_MAX);
        match pane {
            PaneId::Main => self.main = clamped,
            PaneId::Vol => self.vol = clamped,
            PaneId::Macd => self.macd = clamped,
            PaneId::Rsi => self.rsi = clamped,
            PaneId::Kdj => self.kdj = clamped,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubplotOrder(pub [IndicatorKind; MAX_SUBPLOT_PANES]);

impl Default for SubplotOrder {
    fn default() -> Self {
        Self(IndicatorKind::SUB_PLOTS)
    }
}

impl SubplotOrder {
    pub fn sanitize(&mut self) {
        let mut out = [IndicatorKind::Vol; MAX_SUBPLOT_PANES];
        let mut seen = [false; MAX_SUBPLOT_PANES];
        let mut count = 0usize;

        for kind in self.0 {
            if let Some(pos) = IndicatorKind::SUB_PLOTS.iter().position(|&k| k == kind)
                && !seen[pos]
            {
                seen[pos] = true;
                out[count] = kind;
                count += 1;
            }
        }
        for (pos, &kind) in IndicatorKind::SUB_PLOTS.iter().enumerate() {
            if !seen[pos] && count < MAX_SUBPLOT_PANES {
                out[count] = kind;
                count += 1;
            }
        }
        self.0 = out;
    }

    pub fn enabled_subplots(
        self,
        indicators: &CandlestickIndicatorConfig,
    ) -> ([IndicatorKind; MAX_SUBPLOT_PANES], usize) {
        let mut out = [IndicatorKind::Vol; MAX_SUBPLOT_PANES];
        let mut count = 0usize;
        for kind in self.0 {
            if !kind.is_main_overlay() && indicators.is_enabled(kind) {
                out[count] = kind;
                count += 1;
            }
        }
        (out, count)
    }

    pub fn move_enabled(
        &mut self,
        indicators: &CandlestickIndicatorConfig,
        kind: IndicatorKind,
        delta: isize,
    ) -> bool {
        if delta == 0 || kind.is_main_overlay() || !indicators.is_enabled(kind) {
            return false;
        }
        let Some(pos) = self.0.iter().position(|&k| k == kind) else {
            return false;
        };
        if delta < 0 {
            for j in (0..pos).rev() {
                if indicators.is_enabled(self.0[j]) {
                    self.0.swap(pos, j);
                    return true;
                }
            }
        } else {
            for j in (pos + 1)..MAX_SUBPLOT_PANES {
                if indicators.is_enabled(self.0[j]) {
                    self.0.swap(pos, j);
                    return true;
                }
            }
        }
        false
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
    #[serde(rename = "chart_style", default)]
    pub chart_style: ChartStyle,
    #[serde(rename = "adjustment", default)]
    pub adjustment: Adjustment,
    #[serde(rename = "price_scale", default)]
    pub price_scale: PriceScaleMode,
    #[serde(rename = "time_zone", default)]
    pub time_zone: ChartTimeZone,
    #[serde(rename = "pane_weights", default)]
    pub pane_weights: PaneWeights,
    #[serde(rename = "subplot_order", default)]
    pub subplot_order: SubplotOrder,
    #[serde(rename = "indicator", default)]
    pub indicator: CandlestickIndicatorConfig,
}

impl Default for CandlestickTabConfig {
    fn default() -> Self {
        Self {
            timeframe: TimeFrame::Minute1,
            chart_style: ChartStyle::Candles,
            adjustment: Adjustment::None,
            price_scale: PriceScaleMode::Linear,
            time_zone: ChartTimeZone::Local,
            pane_weights: PaneWeights::default(),
            subplot_order: SubplotOrder::default(),
            indicator: CandlestickIndicatorConfig::default(),
        }
    }
}

impl CandlestickTabConfig {
    pub fn sanitize(&mut self) {
        self.time_zone.sanitize();
        self.pane_weights.sanitize();
        self.subplot_order.sanitize();
        self.indicator.sanitize();
    }

    pub fn active_panes(&self) -> ([PaneId; MAX_PANES], usize) {
        let mut out = [PaneId::Main; MAX_PANES];
        let mut count = 1usize;
        let (subs, sub_count) = self.subplot_order.enabled_subplots(&self.indicator);
        for &kind in subs.iter().take(sub_count) {
            if let Some(pane) = PaneId::from_subplot(kind) {
                out[count] = pane;
                count += 1;
            }
        }
        (out, count)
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

const fn timeframe_count_and_unit_key(timeframe: TimeFrame) -> (u8, &'static str) {
    match timeframe {
        TimeFrame::Second1 => (1, "widget.candlestick.timeframe_unit.second"),
        TimeFrame::Minute1 => (1, "widget.candlestick.timeframe_unit.minute"),
        TimeFrame::Minute2 => (2, "widget.candlestick.timeframe_unit.minute"),
        TimeFrame::Minute3 => (3, "widget.candlestick.timeframe_unit.minute"),
        TimeFrame::Minute5 => (5, "widget.candlestick.timeframe_unit.minute"),
        TimeFrame::Minute10 => (10, "widget.candlestick.timeframe_unit.minute"),
        TimeFrame::Minute15 => (15, "widget.candlestick.timeframe_unit.minute"),
        TimeFrame::Minute20 => (20, "widget.candlestick.timeframe_unit.minute"),
        TimeFrame::Minute30 => (30, "widget.candlestick.timeframe_unit.minute"),
        TimeFrame::Minute45 => (45, "widget.candlestick.timeframe_unit.minute"),
        TimeFrame::Hour1 => (1, "widget.candlestick.timeframe_unit.hour"),
        TimeFrame::Hour2 => (2, "widget.candlestick.timeframe_unit.hour"),
        TimeFrame::Hour3 => (3, "widget.candlestick.timeframe_unit.hour"),
        TimeFrame::Hour4 => (4, "widget.candlestick.timeframe_unit.hour"),
        TimeFrame::Hour6 => (6, "widget.candlestick.timeframe_unit.hour"),
        TimeFrame::Hour8 => (8, "widget.candlestick.timeframe_unit.hour"),
        TimeFrame::Hour12 => (12, "widget.candlestick.timeframe_unit.hour"),
        TimeFrame::Day1 => (1, "widget.candlestick.timeframe_unit.day"),
        TimeFrame::Day2 => (2, "widget.candlestick.timeframe_unit.day"),
        TimeFrame::Day3 => (3, "widget.candlestick.timeframe_unit.day"),
        TimeFrame::Week1 => (1, "widget.candlestick.timeframe_unit.week"),
        TimeFrame::Month1 => (1, "widget.candlestick.timeframe_unit.month"),
        TimeFrame::Month3 => (3, "widget.candlestick.timeframe_unit.month"),
        TimeFrame::Quarter1 => (1, "widget.candlestick.timeframe_unit.quarter"),
        TimeFrame::Year1 => (1, "widget.candlestick.timeframe_unit.year"),
    }
}

pub fn timeframe_label(timeframe: TimeFrame, lang: &LanguageState) -> SmolStr {
    let (count, unit_key) = timeframe_count_and_unit_key(timeframe);
    let unit = lang.text(unit_key);
    format_smolstr!("{count}{unit}")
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

const fn default_main_weight() -> u32 {
    MAIN_WEIGHT_DEFAULT
}

const fn default_sub_weight() -> u32 {
    SUB_WEIGHT_DEFAULT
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
