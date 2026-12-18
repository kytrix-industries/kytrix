use std::sync::Arc;

use data_core::{
    decimal::{Decimal, format_decimal_places},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    market::{
        Candle, LongShortRatioPoint, OpenInterestPoint, StatisticsTimeFrame, TakerVolumePoint,
        TimeFrame,
    },
    venue::CapabilityId,
};
use smol_str::{SmolStr, format_smolstr};
use time::{OffsetDateTime, UtcOffset};
use ui::kit::format::{format_percent, format_price};

use crate::viewport::StatsViewport;

pub const FETCH_LIMIT: usize = 500;
const COMPACT_SCI_THRESHOLD: f64 = 1_000_000_000_000_000_000.0;
const NOT_A_READING: SmolStr = SmolStr::new_static("--");
const POW10_F64: [f64; 5] = [1.0, 1e1, 1e2, 1e3, 1e4];
const POW10_U64: [u64; 5] = [1, 10, 100, 1_000, 10_000];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MetricKind {
    OpenInterest,
    TopTraderAccountRatio,
    TopTraderPositionRatio,
    LongShortAccountRatio,
    TakerVolume,
}

impl MetricKind {
    pub const fn capability(self) -> CapabilityId {
        match self {
            Self::OpenInterest => CapabilityId::OpenInterest,
            Self::TopTraderAccountRatio => CapabilityId::TopTraderAccountRatio,
            Self::TopTraderPositionRatio => CapabilityId::TopTraderPositionRatio,
            Self::LongShortAccountRatio => CapabilityId::LongShortAccountRatio,
            Self::TakerVolume => CapabilityId::TakerVolume,
        }
    }

    pub const fn ratio_label_keys(self) -> Option<(&'static str, &'static str, &'static str)> {
        match self {
            Self::TopTraderAccountRatio | Self::LongShortAccountRatio => Some((
                "widget.perpetual_metrics.long_accounts",
                "widget.perpetual_metrics.short_accounts",
                "widget.perpetual_metrics.account_ratio",
            )),
            Self::TopTraderPositionRatio => Some((
                "widget.perpetual_metrics.long_positions",
                "widget.perpetual_metrics.short_positions",
                "widget.perpetual_metrics.position_ratio",
            )),
            Self::OpenInterest | Self::TakerVolume => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuantityUnitLabel {
    Asset(SmolStr),
    Contracts,
    OutcomeTokens,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListingMeta {
    pub price_tick: Decimal,
    pub qty_step: Decimal,
    pub base_unit: QuantityUnitLabel,
    pub quote_label: SmolStr,
}

#[derive(Clone, Debug)]
pub struct PerpetualMetricsWarm {
    pub timeframe: StatisticsTimeFrame,
    pub store: Arc<StatisticsStore>,
    pub prices: Option<Arc<AlignedPriceSeries>>,
    pub meta: Option<ListingMeta>,
    pub viewport: StatsViewport,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OpenInterestStore {
    pub timestamps: Vec<i64>,
    pub points: Vec<OpenInterestPoint>,
    pub qty_f64: Vec<f64>,
    pub notional_f64: Vec<f64>,
    pub qty_delta_f64: Vec<f64>,
    pub notional_delta_f64: Vec<f64>,
    pub has_notional: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LongShortRatioStore {
    pub timestamps: Vec<i64>,
    pub points: Vec<LongShortRatioPoint>,
    pub ratio_f64: Vec<f64>,
    pub long_share_f64: Vec<f64>,
    pub prefix_ratio_sum: Vec<f64>,
    pub prefix_valid_count: Vec<u32>,
}

impl LongShortRatioStore {
    pub fn visible_mean(&self, start: usize, end: usize) -> Option<f64> {
        let len = self.timestamps.len();
        let s = start.min(len);
        let e = end.clamp(s, len);
        let count = self.prefix_valid_count[e] - self.prefix_valid_count[s];
        if count == 0 {
            None
        } else {
            Some((self.prefix_ratio_sum[e] - self.prefix_ratio_sum[s]) / f64::from(count))
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TakerVolumeStore {
    pub timestamps: Vec<i64>,
    pub points: Vec<TakerVolumePoint>,
    pub buy_f64: Vec<f64>,
    pub sell_f64: Vec<f64>,
    pub net_delta_f64: Vec<f64>,
    pub prefix_delta: Vec<f64>,
    pub prefix_buy: Vec<f64>,
    pub prefix_sell: Vec<f64>,
}

impl TakerVolumeStore {
    pub fn cvd_anchored(&self, start: usize, idx: usize) -> f64 {
        let len = self.timestamps.len();
        if idx >= start && idx < len {
            self.prefix_delta[idx + 1] - self.prefix_delta[start]
        } else {
            0.0
        }
    }

    pub fn visible_totals(&self, start: usize, end: usize) -> (f64, f64) {
        let len = self.timestamps.len();
        let s = start.min(len);
        let e = end.clamp(s, len);
        (
            self.prefix_buy[e] - self.prefix_buy[s],
            self.prefix_sell[e] - self.prefix_sell[s],
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StatisticsStore {
    OpenInterest(OpenInterestStore),
    LongShortRatio(LongShortRatioStore),
    TakerVolume(TakerVolumeStore),
}

impl StatisticsStore {
    pub fn len(&self) -> usize {
        match self {
            Self::OpenInterest(store) => store.timestamps.len(),
            Self::LongShortRatio(store) => store.timestamps.len(),
            Self::TakerVolume(store) => store.timestamps.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn timestamps(&self) -> &[i64] {
        match self {
            Self::OpenInterest(store) => &store.timestamps,
            Self::LongShortRatio(store) => &store.timestamps,
            Self::TakerVolume(store) => &store.timestamps,
        }
    }

    pub fn timestamp_at(&self, index: usize) -> Option<UnixMillis> {
        match self {
            Self::OpenInterest(store) => store.points.get(index).map(|p| p.timestamp),
            Self::LongShortRatio(store) => store.points.get(index).map(|p| p.timestamp),
            Self::TakerVolume(store) => store.points.get(index).map(|p| p.timestamp),
        }
    }
}

fn dedup_keep_latest_and_truncate<T>(points: &mut Vec<T>, ts_of: impl Fn(&T) -> i64) {
    if points.len() > 1 {
        let mut write = 0usize;
        for read in 1..points.len() {
            if ts_of(&points[read]) == ts_of(&points[write]) {
                points.swap(write, read);
            } else {
                write += 1;
                if write != read {
                    points.swap(write, read);
                }
            }
        }
        points.truncate(write + 1);
    }
    if points.len() > FETCH_LIMIT {
        let excess = points.len() - FETCH_LIMIT;
        points.drain(..excess);
    }
}

pub fn normalize_open_interest(
    items: impl IntoIterator<Item = OpenInterestPoint>,
) -> Result<Arc<StatisticsStore>, MarketError> {
    let iter = items.into_iter();
    let (_, upper) = iter.size_hint();
    let mut points = Vec::with_capacity(upper.unwrap_or(0).min(FETCH_LIMIT));
    for item in iter {
        if item.timestamp.as_i64() <= 0 {
            continue;
        }
        if item.quantity.is_sign_negative() {
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("negative open interest quantity"),
            });
        }
        if item.notional.is_some_and(|v| v.is_sign_negative()) {
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("negative open interest notional"),
            });
        }
        points.push(item);
    }
    points.sort_by_key(|p| p.timestamp.as_i64());
    dedup_keep_latest_and_truncate(&mut points, |p| p.timestamp.as_i64());

    let n = points.len();
    let mut timestamps = Vec::with_capacity(n);
    let mut qty_f64 = Vec::with_capacity(n);
    let mut notional_f64 = Vec::with_capacity(n);
    let mut qty_delta_f64 = Vec::with_capacity(n);
    let mut notional_delta_f64 = Vec::with_capacity(n);
    let mut has_notional = false;

    for (i, point) in points.iter().enumerate() {
        timestamps.push(point.timestamp.as_i64());
        let q = decimal_as_f64(point.quantity);
        let notional = point.notional.map_or(f64::NAN, decimal_as_f64);
        if notional.is_finite() {
            has_notional = true;
        }
        qty_f64.push(q);
        notional_f64.push(notional);
        if i == 0 {
            qty_delta_f64.push(0.0);
            notional_delta_f64.push(0.0);
        } else {
            qty_delta_f64.push(q - qty_f64[i - 1]);
            let prev_notional = notional_f64[i - 1];
            if notional.is_finite() && prev_notional.is_finite() {
                notional_delta_f64.push(notional - prev_notional);
            } else {
                notional_delta_f64.push(f64::NAN);
            }
        }
    }

    Ok(Arc::new(StatisticsStore::OpenInterest(OpenInterestStore {
        timestamps,
        points,
        qty_f64,
        notional_f64,
        qty_delta_f64,
        notional_delta_f64,
        has_notional,
    })))
}

pub fn normalize_long_short_ratio(
    items: impl IntoIterator<Item = LongShortRatioPoint>,
) -> Result<Arc<StatisticsStore>, MarketError> {
    let iter = items.into_iter();
    let (_, upper) = iter.size_hint();
    let mut points = Vec::with_capacity(upper.unwrap_or(0).min(FETCH_LIMIT));
    for item in iter {
        if item.timestamp.as_i64() <= 0 {
            continue;
        }
        if item.ratio.is_sign_negative() {
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("negative long/short ratio"),
            });
        }
        points.push(item);
    }
    points.sort_by_key(|p| p.timestamp.as_i64());
    dedup_keep_latest_and_truncate(&mut points, |p| p.timestamp.as_i64());

    let n = points.len();
    let mut timestamps = Vec::with_capacity(n);
    let mut ratio_f64 = Vec::with_capacity(n);
    let mut long_share_f64 = Vec::with_capacity(n);
    let mut prefix_ratio_sum = Vec::with_capacity(n + 1);
    let mut prefix_valid_count = Vec::with_capacity(n + 1);
    prefix_ratio_sum.push(0.0);
    prefix_valid_count.push(0);

    let mut running_sum = 0.0;
    let mut running_count = 0u32;
    for point in &points {
        timestamps.push(point.timestamp.as_i64());
        let r = decimal_as_f64(point.ratio);
        if r > 0.0 && r.is_finite() {
            ratio_f64.push(r);
            long_share_f64.push(r / (1.0 + r));
            running_sum += r;
            running_count += 1;
        } else {
            ratio_f64.push(f64::NAN);
            long_share_f64.push(f64::NAN);
        }
        prefix_ratio_sum.push(running_sum);
        prefix_valid_count.push(running_count);
    }

    Ok(Arc::new(StatisticsStore::LongShortRatio(
        LongShortRatioStore {
            timestamps,
            points,
            ratio_f64,
            long_share_f64,
            prefix_ratio_sum,
            prefix_valid_count,
        },
    )))
}

pub fn normalize_taker_volume(
    items: impl IntoIterator<Item = TakerVolumePoint>,
) -> Result<Arc<StatisticsStore>, MarketError> {
    let iter = items.into_iter();
    let (_, upper) = iter.size_hint();
    let mut points = Vec::with_capacity(upper.unwrap_or(0).min(FETCH_LIMIT));
    for item in iter {
        if item.timestamp.as_i64() <= 0 {
            continue;
        }
        if item.buy_volume.is_sign_negative() || item.sell_volume.is_sign_negative() {
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("negative taker volume"),
            });
        }
        points.push(item);
    }
    points.sort_by_key(|p| p.timestamp.as_i64());
    dedup_keep_latest_and_truncate(&mut points, |p| p.timestamp.as_i64());

    let n = points.len();
    let mut timestamps = Vec::with_capacity(n);
    let mut buy_f64 = Vec::with_capacity(n);
    let mut sell_f64 = Vec::with_capacity(n);
    let mut net_delta_f64 = Vec::with_capacity(n);
    let mut prefix_delta = Vec::with_capacity(n + 1);
    let mut prefix_buy = Vec::with_capacity(n + 1);
    let mut prefix_sell = Vec::with_capacity(n + 1);
    prefix_delta.push(0.0);
    prefix_buy.push(0.0);
    prefix_sell.push(0.0);

    let mut acc_delta = 0.0;
    let mut acc_buy = 0.0;
    let mut acc_sell = 0.0;
    for point in &points {
        timestamps.push(point.timestamp.as_i64());
        let buy = decimal_as_f64(point.buy_volume);
        let sell = decimal_as_f64(point.sell_volume);
        let delta = buy - sell;
        buy_f64.push(buy);
        sell_f64.push(sell);
        net_delta_f64.push(delta);
        acc_delta += delta;
        acc_buy += buy;
        acc_sell += sell;
        prefix_delta.push(acc_delta);
        prefix_buy.push(acc_buy);
        prefix_sell.push(acc_sell);
    }

    Ok(Arc::new(StatisticsStore::TakerVolume(TakerVolumeStore {
        timestamps,
        points,
        buy_f64,
        sell_f64,
        net_delta_f64,
        prefix_delta,
        prefix_buy,
        prefix_sell,
    })))
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlignedPriceSeries {
    pub closes: Vec<f64>,
}

impl AlignedPriceSeries {
    pub fn price_at(&self, idx: usize) -> Option<f64> {
        self.closes.get(idx).copied().filter(|v| v.is_finite())
    }
}

pub const fn stats_timeframe_to_candle_timeframe(tf: StatisticsTimeFrame) -> TimeFrame {
    match tf {
        StatisticsTimeFrame::Minute5 => TimeFrame::Minute5,
        StatisticsTimeFrame::Minute15 => TimeFrame::Minute15,
        StatisticsTimeFrame::Minute30 => TimeFrame::Minute30,
        StatisticsTimeFrame::Hour1 => TimeFrame::Hour1,
        StatisticsTimeFrame::Hour2 => TimeFrame::Hour2,
        StatisticsTimeFrame::Hour4 => TimeFrame::Hour4,
        StatisticsTimeFrame::Hour6 => TimeFrame::Hour6,
        StatisticsTimeFrame::Hour12 => TimeFrame::Hour12,
        StatisticsTimeFrame::Day1 => TimeFrame::Day1,
    }
}

pub const fn stats_timeframe_ms(tf: StatisticsTimeFrame) -> i64 {
    match tf {
        StatisticsTimeFrame::Minute5 => 300_000,
        StatisticsTimeFrame::Minute15 => 900_000,
        StatisticsTimeFrame::Minute30 => 1_800_000,
        StatisticsTimeFrame::Hour1 => 3_600_000,
        StatisticsTimeFrame::Hour2 => 7_200_000,
        StatisticsTimeFrame::Hour4 => 14_400_000,
        StatisticsTimeFrame::Hour6 => 21_600_000,
        StatisticsTimeFrame::Hour12 => 43_200_000,
        StatisticsTimeFrame::Day1 => 86_400_000,
    }
}

pub fn align_candles_to_timestamps(
    timestamps: &[i64],
    candles: &[Candle],
    tf_ms: i64,
) -> AlignedPriceSeries {
    if timestamps.is_empty() || candles.is_empty() || tf_ms <= 0 {
        return AlignedPriceSeries {
            closes: vec![f64::NAN; timestamps.len()],
        };
    }
    let strictly_ascending = candles
        .windows(2)
        .all(|w| w[0].open_time.as_i64() < w[1].open_time.as_i64());

    if strictly_ascending {
        return AlignedPriceSeries {
            closes: scan_aligned_closes(
                timestamps,
                candles.len(),
                tf_ms,
                |idx| candles[idx].open_time.as_i64(),
                |idx| decimal_as_f64(candles[idx].close),
            ),
        };
    }

    let mut pairs: Vec<(i64, f64)> = candles
        .iter()
        .map(|c| (c.open_time.as_i64(), decimal_as_f64(c.close)))
        .collect();
    pairs.sort_by_key(|&(ts, _)| ts);
    dedup_keep_latest_and_truncate_unbounded(&mut pairs, |&(ts, _)| ts);

    AlignedPriceSeries {
        closes: scan_aligned_closes(
            timestamps,
            pairs.len(),
            tf_ms,
            |idx| pairs[idx].0,
            |idx| pairs[idx].1,
        ),
    }
}

fn dedup_keep_latest_and_truncate_unbounded<T>(points: &mut Vec<T>, ts_of: impl Fn(&T) -> i64) {
    if points.len() <= 1 {
        return;
    }
    let mut write = 0usize;
    for read in 1..points.len() {
        if ts_of(&points[read]) == ts_of(&points[write]) {
            points.swap(write, read);
        } else {
            write += 1;
            if write != read {
                points.swap(write, read);
            }
        }
    }
    points.truncate(write + 1);
}

fn scan_aligned_closes(
    timestamps: &[i64],
    candle_len: usize,
    tf_ms: i64,
    get_ts: impl Fn(usize) -> i64,
    get_close: impl Fn(usize) -> f64,
) -> Vec<f64> {
    let mut closes = Vec::with_capacity(timestamps.len());
    let mut j = 0usize;
    for &ts in timestamps {
        while j + 1 < candle_len && get_ts(j + 1) <= ts {
            j += 1;
        }
        let candle_ts = get_ts(j);
        let val = if candle_ts == ts || (candle_ts <= ts && ts - candle_ts < tf_ms) {
            let close = get_close(j);
            if close.is_finite() && close > 0.0 {
                close
            } else {
                f64::NAN
            }
        } else {
            f64::NAN
        };
        closes.push(val);
    }
    closes
}

pub fn decimal_as_f64(value: Decimal) -> f64 {
    f64::try_from(value).unwrap_or(0.0)
}

pub fn ratio_shares(ratio: Decimal) -> Option<(f64, f64)> {
    let value = decimal_as_f64(ratio);
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    let long_share = value / (1.0 + value);
    long_share
        .is_finite()
        .then_some((long_share, 1.0 - long_share))
}

pub fn format_quantity_value(value: Decimal, tick: Option<Decimal>) -> SmolStr {
    format_decimal_with_tick(value, tick)
}

pub fn format_price_value(value: Decimal, tick: Option<Decimal>) -> SmolStr {
    format_decimal_with_tick(value, tick)
}

pub fn format_price_f64(value: f64, tick: Option<Decimal>) -> SmolStr {
    if !value.is_finite() {
        return NOT_A_READING;
    }
    let places = match tick {
        Some(step) if step > Decimal::ZERO => step.normalize().scale().min(12) as usize,
        _ => {
            let abs = value.abs();
            if abs >= 1000.0 {
                2
            } else if abs >= 1.0 {
                4
            } else {
                6
            }
        }
    };
    format_price(value, places)
}

fn format_decimal_with_tick(value: Decimal, tick: Option<Decimal>) -> SmolStr {
    if value.is_sign_negative() {
        return NOT_A_READING;
    }
    match tick {
        Some(step) if step > Decimal::ZERO => {
            let norm = step.normalize();
            let places = norm.scale();
            let snapped = if norm.mantissa() == 1 {
                value
            } else {
                value
                    .checked_div(step)
                    .and_then(|q| q.round().checked_mul(step))
                    .unwrap_or(value)
            };
            group_digits(&format_decimal_places(snapped, places))
        }
        _ => {
            let f = decimal_as_f64(value);
            format_compact(f, f)
        }
    }
}

pub fn format_compact(value: f64, step: f64) -> SmolStr {
    format_compact_impl(value, step, false)
}

pub fn format_signed_compact(value: f64) -> SmolStr {
    format_compact_impl(value, value, true)
}

fn format_compact_impl(value: f64, step: f64, signed: bool) -> SmolStr {
    if !value.is_finite() {
        return NOT_A_READING;
    }
    let absolute = value.abs();
    if absolute >= COMPACT_SCI_THRESHOLD {
        if signed && value > 0.0 {
            return format_smolstr!("+{value:.2e}");
        }
        return format_smolstr!("{value:.2e}");
    }
    let step = step.abs();
    let (divisor, suffix) = if absolute >= 1_000_000_000_000.0 && step >= 100_000_000_000.0 {
        (1_000_000_000_000.0, Some(b'T'))
    } else if absolute >= 1_000_000_000.0 && step >= 100_000_000.0 {
        (1_000_000_000.0, Some(b'B'))
    } else if absolute >= 1_000_000.0 && step >= 100_000.0 {
        (1_000_000.0, Some(b'M'))
    } else if absolute >= 1_000.0 && step >= 100.0 {
        (1_000.0, Some(b'K'))
    } else {
        (1.0, None)
    };
    let scaled_abs = absolute / divisor;
    let scaled_step = step / divisor;
    let precision = if !scaled_step.is_finite() || scaled_step <= 0.0 || scaled_step >= 1.0 {
        if divisor > 1.0 {
            2
        } else if signed && absolute > 0.0 && absolute < 100.0 {
            if absolute >= 1.0 { 2 } else { 4 }
        } else {
            0
        }
    } else {
        (-scaled_step.log10()).ceil().clamp(0.0, 4.0) as usize
    };
    let sign = if value < 0.0 {
        Some(b'-')
    } else if signed && value > 0.0 {
        Some(b'+')
    } else {
        None
    };
    format_trimmed_stack(scaled_abs, precision, sign, suffix)
}

fn format_trimmed_stack(
    abs_val: f64,
    precision: usize,
    sign: Option<u8>,
    suffix: Option<u8>,
) -> SmolStr {
    let p = precision.min(4);
    let rounded_f = (abs_val * POW10_F64[p]).round();
    if rounded_f >= (u64::MAX as f64) * 0.5 {
        let mut text = format!("{abs_val:.p$}");
        if text.contains('.') {
            while text.ends_with('0') {
                text.pop();
            }
            if text.ends_with('.') {
                text.pop();
            }
        }
        let s = if rounded_f > 0.0 {
            sign.map(char::from)
        } else {
            None
        };
        let suf = suffix.map(char::from);
        return match (s, suf) {
            (Some(sc), Some(sf)) => format_smolstr!("{sc}{text}{sf}"),
            (Some(sc), None) => format_smolstr!("{sc}{text}"),
            (None, Some(sf)) => format_smolstr!("{text}{sf}"),
            (None, None) => SmolStr::new(&text),
        };
    }

    let scaled = rounded_f as u64;
    let scale = POW10_U64[p];
    let mut int_part = scaled / scale;
    let mut frac = scaled % scale;
    let mut buf = [0u8; 40];
    let mut pos = buf.len();
    if let Some(sf) = suffix {
        pos -= 1;
        buf[pos] = sf;
    }
    if p > 0 && frac > 0 {
        let mut rem_digits = p;
        while rem_digits > 0 && frac.is_multiple_of(10) {
            frac /= 10;
            rem_digits -= 1;
        }
        for _ in 0..rem_digits {
            pos -= 1;
            buf[pos] = b'0' + (frac % 10) as u8;
            frac /= 10;
        }
        pos -= 1;
        buf[pos] = b'.';
    }
    loop {
        pos -= 1;
        buf[pos] = b'0' + (int_part % 10) as u8;
        int_part /= 10;
        if int_part == 0 {
            break;
        }
    }
    if scaled > 0
        && let Some(sc) = sign
    {
        pos -= 1;
        buf[pos] = sc;
    }
    SmolStr::new(std::str::from_utf8(&buf[pos..]).unwrap_or("--"))
}

pub fn format_ratio(value: f64) -> SmolStr {
    if !value.is_finite() {
        return NOT_A_READING;
    }
    if value != 0.0 && (value.abs() < 0.0001 || value.abs() >= 1_000_000_000.0) {
        return format_smolstr!("{value:.2e}");
    }
    format_price(value, 3)
}

pub fn format_share(value: f64) -> SmolStr {
    if !value.is_finite() {
        return NOT_A_READING;
    }
    format_percent(value * 100.0, 2, false)
}

pub fn format_signed_percent(pct: f64) -> SmolStr {
    format_percent(pct, 2, true)
}

pub fn format_axis_time(timestamp_ms: i64, offset: UtcOffset) -> SmolStr {
    let Some(dt) = millis_to_offset(timestamp_ms, offset) else {
        return NOT_A_READING;
    };
    let month = u8::from(dt.month());
    let day = dt.day();
    let hour = dt.hour();
    let minute = dt.minute();
    let buf = [
        b'0' + month / 10,
        b'0' + month % 10,
        b'-',
        b'0' + day / 10,
        b'0' + day % 10,
        b' ',
        b'0' + hour / 10,
        b'0' + hour % 10,
        b':',
        b'0' + minute / 10,
        b'0' + minute % 10,
    ];
    SmolStr::new(std::str::from_utf8(&buf).unwrap_or("--"))
}

pub fn format_full_time(timestamp_ms: i64, offset: UtcOffset) -> SmolStr {
    let Some(dt) = millis_to_offset(timestamp_ms, offset) else {
        return NOT_A_READING;
    };
    let year = dt.year();
    if !(0..=9999).contains(&year) {
        return NOT_A_READING;
    }
    let y = year as u16;
    let month = u8::from(dt.month());
    let day = dt.day();
    let hour = dt.hour();
    let minute = dt.minute();
    let buf = [
        b'0' + (y / 1000) as u8,
        b'0' + ((y / 100) % 10) as u8,
        b'0' + ((y / 10) % 10) as u8,
        b'0' + (y % 10) as u8,
        b'-',
        b'0' + month / 10,
        b'0' + month % 10,
        b'-',
        b'0' + day / 10,
        b'0' + day % 10,
        b' ',
        b'0' + hour / 10,
        b'0' + hour % 10,
        b':',
        b'0' + minute / 10,
        b'0' + minute % 10,
    ];
    SmolStr::new(std::str::from_utf8(&buf).unwrap_or("--"))
}

pub fn format_countdown(remaining_secs: u64) -> SmolStr {
    let mins = remaining_secs / 60;
    let secs = remaining_secs % 60;
    let mut buf = [0u8; 16];
    let mut pos = buf.len();
    pos -= 1;
    buf[pos] = b'0' + (secs % 10) as u8;
    pos -= 1;
    buf[pos] = b'0' + (secs / 10) as u8;
    pos -= 1;
    buf[pos] = b':';
    let mut m = mins;
    let mut m_digits = 0usize;
    loop {
        pos -= 1;
        buf[pos] = b'0' + (m % 10) as u8;
        m /= 10;
        m_digits += 1;
        if (m == 0 && m_digits >= 2) || pos == 0 {
            break;
        }
    }
    SmolStr::new(std::str::from_utf8(&buf[pos..]).unwrap_or("00:00"))
}

fn group_digits(input: &str) -> SmolStr {
    let (sign, rest) = match input.strip_prefix('-') {
        Some(stripped) => (true, stripped),
        None => (false, input),
    };
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rest, None),
    };
    let len = int_part.len();
    if len <= 3 {
        return SmolStr::new(input);
    }
    let needed = usize::from(sign) + len + (len - 1) / 3 + frac_part.map_or(0, |f| 1 + f.len());
    if needed > 64 {
        let mut grouped = String::with_capacity(needed);
        if sign {
            grouped.push('-');
        }
        for (idx, ch) in int_part.chars().enumerate() {
            if idx > 0 && (len - idx).is_multiple_of(3) {
                grouped.push(',');
            }
            grouped.push(ch);
        }
        if let Some(frac) = frac_part {
            grouped.push('.');
            grouped.push_str(frac);
        }
        return SmolStr::new(&grouped);
    }
    let mut buf = [0u8; 64];
    let mut pos = 0usize;
    if sign {
        buf[pos] = b'-';
        pos += 1;
    }
    for (idx, &b) in int_part.as_bytes().iter().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            buf[pos] = b',';
            pos += 1;
        }
        buf[pos] = b;
        pos += 1;
    }
    if let Some(frac) = frac_part {
        buf[pos] = b'.';
        pos += 1;
        let fb = frac.as_bytes();
        buf[pos..pos + fb.len()].copy_from_slice(fb);
        pos += fb.len();
    }
    SmolStr::new(std::str::from_utf8(&buf[..pos]).unwrap_or("--"))
}

fn millis_to_offset(timestamp_ms: i64, offset: UtcOffset) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(offset))
}
