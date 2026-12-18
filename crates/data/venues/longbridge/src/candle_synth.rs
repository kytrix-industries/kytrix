use ahash::AHashSet;
use data_core::{decimal::Decimal, time::UnixMillis};
use jiff::{Span, Timestamp, Zoned, civil::Date, tz::TimeZone};
use longbridge_proto::quote::{AdjustType, Period};
use market_model::{
    error::MarketError,
    market::{Adjustment, Candle, TimeFrame},
};
use smol_str::SmolStr;

const OVERNIGHT_END_MIN: u16 = 4 * 60;
const PRE_END_MIN: u16 = 9 * 60 + 30;
const REGULAR_END_NORMAL_MIN: u16 = 16 * 60;
const REGULAR_END_HALF_MIN: u16 = 13 * 60;
const POST_END_NORMAL_MIN: u16 = 20 * 60;
const POST_END_HALF_MIN: u16 = 17 * 60;
const OVERNIGHT_START_MIN: u16 = 20 * 60;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsSession {
    Pre,
    Regular,
    Post,
    Overnight,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TradeEffect {
    PriceAndVolume,
    VolumeOnly,
    Ignore,
}

#[derive(Clone, Default)]
pub struct MarketCalendar {
    half_trade_days: AHashSet<Date>,
}

impl MarketCalendar {
    pub fn from_yyyymmdd(half_days: &[String]) -> Self {
        let mut set = AHashSet::with_capacity(half_days.len());
        for raw in half_days {
            if let Some(date) = parse_yyyymmdd(raw) {
                set.insert(date);
            }
        }
        Self {
            half_trade_days: set,
        }
    }

    pub fn is_half_day(&self, date: Date) -> bool {
        self.half_trade_days.contains(&date)
    }

    pub fn session_at(&self, ts_secs: i64) -> Option<UsSession> {
        let zoned = Timestamp::from_second(ts_secs)
            .ok()?
            .to_zoned(ny_timezone());
        self.session_at_zoned(&zoned)
    }

    fn session_at_zoned(&self, zoned: &Zoned) -> Option<UsSession> {
        let mins = u16::try_from(zoned.hour()).expect("hour non-negative") * 60
            + u16::try_from(zoned.minute()).expect("minute non-negative");
        if mins < OVERNIGHT_END_MIN {
            return Some(UsSession::Overnight);
        }
        if mins < PRE_END_MIN {
            return Some(UsSession::Pre);
        }
        if self.is_half_day(zoned.date()) {
            if mins < REGULAR_END_HALF_MIN {
                Some(UsSession::Regular)
            } else if mins < POST_END_HALF_MIN {
                Some(UsSession::Post)
            } else if mins >= OVERNIGHT_START_MIN {
                Some(UsSession::Overnight)
            } else {
                None
            }
        } else if mins < REGULAR_END_NORMAL_MIN {
            Some(UsSession::Regular)
        } else if mins < POST_END_NORMAL_MIN {
            Some(UsSession::Post)
        } else {
            Some(UsSession::Overnight)
        }
    }
}

pub(crate) fn ny_timezone() -> TimeZone {
    TimeZone::get("America/New_York").expect("America/New_York timezone is bundled")
}

pub(crate) fn parse_yyyymmdd(raw: &str) -> Option<Date> {
    let trimmed = raw.trim();
    let b = trimmed.as_bytes();
    if b.len() != 8 || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let year = i16::from(b[0] - b'0') * 1000
        + i16::from(b[1] - b'0') * 100
        + i16::from(b[2] - b'0') * 10
        + i16::from(b[3] - b'0');
    let month = ((b[4] - b'0') * 10 + (b[5] - b'0')) as i8;
    let day = ((b[6] - b'0') * 10 + (b[7] - b'0')) as i8;
    Date::new(year, month, day).ok()
}

pub(crate) fn format_yyyymmdd(date: Date) -> String {
    format!("{:04}{:02}{:02}", date.year(), date.month(), date.day())
}

pub(crate) fn supported_us_timeframes() -> Vec<TimeFrame> {
    vec![
        TimeFrame::Minute1,
        TimeFrame::Minute2,
        TimeFrame::Minute3,
        TimeFrame::Minute5,
        TimeFrame::Minute10,
        TimeFrame::Minute15,
        TimeFrame::Minute20,
        TimeFrame::Minute30,
        TimeFrame::Minute45,
        TimeFrame::Hour1,
        TimeFrame::Hour2,
        TimeFrame::Hour3,
        TimeFrame::Hour4,
        TimeFrame::Day1,
        TimeFrame::Week1,
        TimeFrame::Month1,
        TimeFrame::Quarter1,
        TimeFrame::Year1,
    ]
}

pub(crate) fn timeframe_to_period(tf: TimeFrame) -> Result<Period, MarketError> {
    match tf {
        TimeFrame::Minute1 => Ok(Period::OneMinute),
        TimeFrame::Minute2 => Ok(Period::TwoMinute),
        TimeFrame::Minute3 => Ok(Period::ThreeMinute),
        TimeFrame::Minute5 => Ok(Period::FiveMinute),
        TimeFrame::Minute10 => Ok(Period::TenMinute),
        TimeFrame::Minute15 => Ok(Period::FifteenMinute),
        TimeFrame::Minute20 => Ok(Period::TwentyMinute),
        TimeFrame::Minute30 => Ok(Period::ThirtyMinute),
        TimeFrame::Minute45 => Ok(Period::FortyFiveMinute),
        TimeFrame::Hour1 => Ok(Period::SixtyMinute),
        TimeFrame::Hour2 => Ok(Period::TwoHour),
        TimeFrame::Hour3 => Ok(Period::ThreeHour),
        TimeFrame::Hour4 => Ok(Period::FourHour),
        TimeFrame::Day1 => Ok(Period::Day),
        TimeFrame::Week1 => Ok(Period::Week),
        TimeFrame::Month1 => Ok(Period::Month),
        TimeFrame::Quarter1 => Ok(Period::Quarter),
        TimeFrame::Year1 => Ok(Period::Year),
        _ => Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported longbridge timeframe"),
        }),
    }
}

pub(crate) const fn adjustment_to_proto(adjustment: Adjustment) -> AdjustType {
    match adjustment {
        Adjustment::None => AdjustType::NoAdjust,
        Adjustment::Forward => AdjustType::ForwardAdjust,
    }
}

pub(crate) const fn intraday_period_minutes(tf: TimeFrame) -> Option<u16> {
    match tf {
        TimeFrame::Minute1 => Some(1),
        TimeFrame::Minute2 => Some(2),
        TimeFrame::Minute3 => Some(3),
        TimeFrame::Minute5 => Some(5),
        TimeFrame::Minute10 => Some(10),
        TimeFrame::Minute15 => Some(15),
        TimeFrame::Minute20 => Some(20),
        TimeFrame::Minute30 => Some(30),
        TimeFrame::Minute45 => Some(45),
        TimeFrame::Hour1 => Some(60),
        TimeFrame::Hour2 => Some(120),
        TimeFrame::Hour3 => Some(180),
        TimeFrame::Hour4 => Some(240),
        _ => None,
    }
}

pub(crate) fn format_ny_offset_query(
    ts: UnixMillis,
    tf: TimeFrame,
) -> Result<(String, String), MarketError> {
    let zoned = Timestamp::from_second(ts.as_secs())
        .map_err(|_| MarketError::InvalidRequest {
            reason: SmolStr::new_static("timestamp out of range"),
        })?
        .to_zoned(ny_timezone());
    let date = format_yyyymmdd(zoned.date());
    let minute = if intraday_period_minutes(tf).is_some() {
        format!("{:02}{:02}", zoned.hour(), zoned.minute())
    } else {
        String::new()
    };
    Ok((date, minute))
}

pub fn classify_us_trade_type(trade_type: &str, session: UsSession) -> TradeEffect {
    match trade_type {
        "" | "A" | "B" | "D" | "E" | "F" | "K" | "S" | "X" | "1" => TradeEffect::PriceAndVolume,
        "C" | "G" | "H" | "V" | "W" => TradeEffect::VolumeOnly,
        "I" => match session {
            UsSession::Pre | UsSession::Post => TradeEffect::PriceAndVolume,
            UsSession::Regular | UsSession::Overnight => TradeEffect::VolumeOnly,
        },
        _ => TradeEffect::Ignore,
    }
}

pub fn bucket_open_time_ms(
    ts_secs: i64,
    timeframe: TimeFrame,
    calendar: &MarketCalendar,
) -> Option<UnixMillis> {
    if ts_secs < 0 {
        return None;
    }
    let tz = ny_timezone();
    let zoned = Timestamp::from_second(ts_secs).ok()?.to_zoned(tz.clone());
    let session = calendar.session_at_zoned(&zoned)?;
    let date = zoned.date();

    if let Some(period_mins) = intraday_period_minutes(timeframe) {
        let mins = u16::try_from(zoned.hour()).expect("hour non-negative") * 60
            + u16::try_from(zoned.minute()).expect("minute non-negative");
        let half = calendar.is_half_day(date);
        let (anchor_date, anchor_hour, anchor_min, elapsed_mins) = match session {
            UsSession::Pre => (date, 4i8, 0i8, mins - OVERNIGHT_END_MIN),
            UsSession::Regular => (date, 9i8, 30i8, mins - PRE_END_MIN),
            UsSession::Post => {
                if half {
                    (date, 13i8, 0i8, mins - REGULAR_END_HALF_MIN)
                } else {
                    (date, 16i8, 0i8, mins - REGULAR_END_NORMAL_MIN)
                }
            }
            UsSession::Overnight => {
                if mins >= OVERNIGHT_START_MIN {
                    (date, 20i8, 0i8, mins - OVERNIGHT_START_MIN)
                } else {
                    let prev_day = date.yesterday().expect("date after 1970 has previous day");
                    (prev_day, 20i8, 0i8, (24 * 60 - OVERNIGHT_START_MIN) + mins)
                }
            }
        };
        let bucket_offset_mins = (elapsed_mins / period_mins) * period_mins;
        let anchor_secs = anchor_date
            .at(anchor_hour, anchor_min, 0, 0)
            .to_zoned(tz)
            .expect("anchor time is valid in America/New_York")
            .timestamp()
            .as_second();
        let bucket_secs = anchor_secs + i64::from(bucket_offset_mins) * 60;
        return UnixMillis::from_secs(bucket_secs);
    }

    let bucket_date = match timeframe {
        TimeFrame::Day1 => date,
        TimeFrame::Week1 => {
            let offset = i64::from(date.weekday().to_monday_zero_offset());
            date.checked_sub(Span::new().days(offset))
                .expect("monday date is valid")
        }
        TimeFrame::Month1 => date.first_of_month(),
        TimeFrame::Quarter1 => {
            let q_month = ((date.month() - 1) / 3) * 3 + 1;
            Date::new(date.year(), q_month, 1).expect("quarter start date is valid")
        }
        TimeFrame::Year1 => Date::new(date.year(), 1, 1).expect("year start date is valid"),
        _ => return None,
    };

    let bucket_secs = bucket_date
        .at(0, 0, 0, 0)
        .to_zoned(tz)
        .expect("midnight is valid in America/New_York")
        .timestamp()
        .as_second();
    UnixMillis::from_secs(bucket_secs)
}

pub struct CandleSynthesizer {
    timeframe: TimeFrame,
    calendar: MarketCalendar,
    active: Option<Candle>,
    has_trade_feed: bool,
}

impl CandleSynthesizer {
    pub fn new(timeframe: TimeFrame, calendar: MarketCalendar) -> Self {
        Self {
            timeframe,
            calendar,
            active: None,
            has_trade_feed: false,
        }
    }

    pub fn apply_trade(
        &mut self,
        ts_secs: i64,
        price: Decimal,
        volume: Decimal,
        trade_type: &str,
    ) -> Vec<Candle> {
        self.has_trade_feed = true;
        if price <= Decimal::ZERO || volume.is_sign_negative() {
            return Vec::new();
        }
        let Some(session) = self.calendar.session_at(ts_secs) else {
            return Vec::new();
        };
        let effect = classify_us_trade_type(trade_type, session);
        if effect == TradeEffect::Ignore {
            return Vec::new();
        }
        let Some(bucket) = bucket_open_time_ms(ts_secs, self.timeframe, &self.calendar) else {
            return Vec::new();
        };
        let quote_vol = price * volume;
        self.apply_bucket_update(bucket, price, volume, quote_vol, effect)
    }

    pub fn apply_quote(
        &mut self,
        ts_secs: i64,
        price: Decimal,
        volume: Decimal,
        turnover: Decimal,
    ) -> Vec<Candle> {
        if self.has_trade_feed || price <= Decimal::ZERO || volume.is_sign_negative() {
            return Vec::new();
        }
        let Some(bucket) = bucket_open_time_ms(ts_secs, self.timeframe, &self.calendar) else {
            return Vec::new();
        };
        let quote_vol = if turnover.is_sign_negative() {
            Decimal::ZERO
        } else {
            turnover
        };
        self.apply_bucket_update(
            bucket,
            price,
            volume,
            quote_vol,
            TradeEffect::PriceAndVolume,
        )
    }

    fn apply_bucket_update(
        &mut self,
        bucket: UnixMillis,
        price: Decimal,
        volume: Decimal,
        quote_volume: Decimal,
        effect: TradeEffect,
    ) -> Vec<Candle> {
        let mut out = Vec::with_capacity(2);
        match self.active {
            Some(mut current) if current.open_time == bucket => {
                if effect == TradeEffect::PriceAndVolume {
                    current.high = current.high.max(price);
                    current.low = current.low.min(price);
                    current.close = price;
                }
                current.volume += volume;
                current.quote_volume += quote_volume;
                self.active = Some(current);
                out.push(current);
            }
            Some(current) if bucket < current.open_time => {}
            Some(mut previous) => {
                if effect == TradeEffect::PriceAndVolume {
                    previous.is_closed = true;
                    out.push(previous);
                    let next = Candle {
                        open_time: bucket,
                        open: price,
                        high: price,
                        low: price,
                        close: price,
                        volume,
                        quote_volume,
                        is_closed: false,
                    };
                    self.active = Some(next);
                    out.push(next);
                }
            }
            None => {
                if effect == TradeEffect::PriceAndVolume {
                    let next = Candle {
                        open_time: bucket,
                        open: price,
                        high: price,
                        low: price,
                        close: price,
                        volume,
                        quote_volume,
                        is_closed: false,
                    };
                    self.active = Some(next);
                    out.push(next);
                }
            }
        }
        out
    }
}
