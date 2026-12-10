use std::{collections::BTreeMap, sync::Arc};

use data_core::{Decimal, UnixMillis, format_decimal_places};
use market_model::{
    CapabilityId, LongShortRatioPoint, MarketError, OpenInterestPoint, StatisticsTimeFrame,
    TakerVolumePoint,
};
use smol_str::{SmolStr, format_smolstr};
use time::{OffsetDateTime, UtcOffset};

pub const POINT_LIMIT: u16 = 30;
const COMPACT_SCI_THRESHOLD: f64 = 1_000_000_000_000_000_000.0;
const NOT_A_READING: SmolStr = SmolStr::new_static("--");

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

    pub const fn has_left_axis(self) -> bool {
        !matches!(self, Self::TakerVolume)
    }

    pub const fn ratio_label_keys(self) -> Option<(&'static str, &'static str, &'static str)> {
        match self {
            Self::TopTraderAccountRatio | Self::LongShortAccountRatio => Some((
                "widget.perpetual_statistics.long_accounts",
                "widget.perpetual_statistics.short_accounts",
                "widget.perpetual_statistics.account_ratio",
            )),
            Self::TopTraderPositionRatio => Some((
                "widget.perpetual_statistics.long_positions",
                "widget.perpetual_statistics.short_positions",
                "widget.perpetual_statistics.position_ratio",
            )),
            Self::OpenInterest | Self::TakerVolume => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatisticsSeries {
    OpenInterest(Arc<[OpenInterestPoint]>),
    LongShortRatio(Arc<[LongShortRatioPoint]>),
    TakerVolume(Arc<[TakerVolumePoint]>),
}

impl StatisticsSeries {
    pub fn len(&self) -> usize {
        match self {
            Self::OpenInterest(points) => points.len(),
            Self::LongShortRatio(points) => points.len(),
            Self::TakerVolume(points) => points.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn timestamp_at(&self, index: usize) -> Option<UnixMillis> {
        match self {
            Self::OpenInterest(points) => points.get(index).map(|point| point.timestamp),
            Self::LongShortRatio(points) => points.get(index).map(|point| point.timestamp),
            Self::TakerVolume(points) => points.get(index).map(|point| point.timestamp),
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
pub struct PerpetualStatisticsWarm {
    pub timeframe: StatisticsTimeFrame,
    pub series: StatisticsSeries,
    pub meta: Option<ListingMeta>,
}

pub fn normalize_open_interest(
    items: impl IntoIterator<Item = OpenInterestPoint>,
) -> Result<StatisticsSeries, MarketError> {
    let mut points = BTreeMap::new();
    for item in items {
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
        insert_latest(&mut points, item.timestamp.as_i64(), item);
    }
    let latest: Vec<OpenInterestPoint> = points.into_values().collect();
    Ok(StatisticsSeries::OpenInterest(latest.into()))
}

pub fn normalize_long_short_ratio(
    items: impl IntoIterator<Item = LongShortRatioPoint>,
) -> Result<StatisticsSeries, MarketError> {
    let mut points = BTreeMap::new();
    for item in items {
        if item.timestamp.as_i64() <= 0 {
            continue;
        }
        if item.ratio.is_sign_negative() {
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("negative long/short ratio"),
            });
        }
        insert_latest(&mut points, item.timestamp.as_i64(), item);
    }
    let latest: Vec<LongShortRatioPoint> = points.into_values().collect();
    Ok(StatisticsSeries::LongShortRatio(latest.into()))
}

pub fn normalize_taker_volume(
    items: impl IntoIterator<Item = TakerVolumePoint>,
) -> Result<StatisticsSeries, MarketError> {
    let mut points = BTreeMap::new();
    for item in items {
        if item.timestamp.as_i64() <= 0 {
            continue;
        }
        if item.buy_volume.is_sign_negative() || item.sell_volume.is_sign_negative() {
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("negative taker volume"),
            });
        }
        insert_latest(&mut points, item.timestamp.as_i64(), item);
    }
    let latest: Vec<TakerVolumePoint> = points.into_values().collect();
    Ok(StatisticsSeries::TakerVolume(latest.into()))
}

fn insert_latest<T>(points: &mut BTreeMap<i64, T>, timestamp: i64, point: T) {
    let limit = usize::from(POINT_LIMIT);
    if points.len() == limit
        && !points.contains_key(&timestamp)
        && points
            .first_key_value()
            .is_some_and(|(&oldest, _)| timestamp < oldest)
    {
        return;
    }
    points.insert(timestamp, point);
    if points.len() > limit {
        points.pop_first();
    }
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
    if !value.is_finite() {
        return NOT_A_READING;
    }
    let absolute = value.abs();
    if absolute >= COMPACT_SCI_THRESHOLD {
        return format_smolstr!("{value:.2e}");
    }
    let step = step.abs();
    let (divisor, suffix) = if absolute >= 1_000_000_000_000.0 && step >= 100_000_000_000.0 {
        (1_000_000_000_000.0, "T")
    } else if absolute >= 1_000_000_000.0 && step >= 100_000_000.0 {
        (1_000_000_000.0, "B")
    } else if absolute >= 1_000_000.0 && step >= 100_000.0 {
        (1_000_000.0, "M")
    } else if absolute >= 1_000.0 && step >= 100.0 {
        (1_000.0, "K")
    } else {
        (1.0, "")
    };
    let scaled = value / divisor;
    let scaled_step = step / divisor;
    let precision = if !scaled_step.is_finite() || scaled_step <= 0.0 || scaled_step >= 1.0 {
        if divisor > 1.0 { 2 } else { 0 }
    } else {
        (-scaled_step.log10()).ceil().clamp(0.0, 4.0) as usize
    };
    let mut text = format!("{scaled:.precision$}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    format_smolstr!("{text}{suffix}")
}

pub fn format_ratio(value: f64) -> SmolStr {
    if !value.is_finite() {
        return NOT_A_READING;
    }
    if value != 0.0 && (value.abs() < 0.0001 || value.abs() >= 1_000_000_000.0) {
        return format_smolstr!("{value:.2e}");
    }
    format_smolstr!("{value:.3}")
}

pub fn format_share(value: f64) -> SmolStr {
    if !value.is_finite() {
        return NOT_A_READING;
    }
    format_smolstr!("{:.2}%", value * 100.0)
}

pub fn format_axis_time(timestamp_ms: i64, offset: UtcOffset) -> SmolStr {
    millis_to_offset(timestamp_ms, offset).map_or(NOT_A_READING, |dt| {
        format_smolstr!(
            "{:02}-{:02} {:02}:{:02}",
            u8::from(dt.month()),
            dt.day(),
            dt.hour(),
            dt.minute()
        )
    })
}

pub fn format_tooltip_time(timestamp_ms: i64, offset: UtcOffset) -> SmolStr {
    millis_to_offset(timestamp_ms, offset).map_or(NOT_A_READING, |dt| {
        format_smolstr!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            dt.year(),
            u8::from(dt.month()),
            dt.day(),
            dt.hour(),
            dt.minute()
        )
    })
}

pub fn format_countdown(remaining_secs: u64) -> SmolStr {
    let mins = remaining_secs / 60;
    let secs = remaining_secs % 60;
    format_smolstr!("{mins:02}:{secs:02}")
}

fn group_digits(input: &str) -> SmolStr {
    let (sign, rest) = match input.strip_prefix('-') {
        Some(stripped) => ("-", stripped),
        None => ("", input),
    };
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rest, None),
    };
    let len = int_part.len();
    if len <= 3 {
        return SmolStr::new(input);
    }
    let mut grouped = String::with_capacity(len + len / 3);
    for (idx, ch) in int_part.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    match frac_part {
        Some(frac) => format_smolstr!("{sign}{grouped}.{frac}"),
        None => format_smolstr!("{sign}{grouped}"),
    }
}

fn millis_to_offset(timestamp_ms: i64, offset: UtcOffset) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(offset))
}
