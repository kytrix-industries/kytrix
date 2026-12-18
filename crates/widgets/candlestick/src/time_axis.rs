use jiff::{Timestamp, tz::TimeZone};
use market_model::market::TimeFrame;
use smol_str::{SmolStr, format_smolstr};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use crate::config::ChartTimeZone;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeZonePreset {
    pub zone: ChartTimeZone,
    pub city_tag: Option<&'static str>,
}

pub const TIME_ZONE_PRESETS: [TimeZonePreset; 28] = [
    TimeZonePreset {
        zone: ChartTimeZone::Local,
        city_tag: None,
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(0),
        city_tag: Some("UTC / London"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(8),
        city_tag: Some("Shanghai / HK / SG"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(9),
        city_tag: Some("Tokyo / Seoul"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-5),
        city_tag: Some("New York"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-4),
        city_tag: Some("Santiago"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-8),
        city_tag: Some("Los Angeles"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(1),
        city_tag: Some("Frankfurt"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(4),
        city_tag: Some("Dubai"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(10),
        city_tag: Some("Sydney"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-12),
        city_tag: None,
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-11),
        city_tag: None,
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-10),
        city_tag: Some("Honolulu"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-9),
        city_tag: Some("Anchorage"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-7),
        city_tag: Some("Denver"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-6),
        city_tag: Some("Chicago"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-3),
        city_tag: Some("Sao Paulo"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-2),
        city_tag: None,
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(-1),
        city_tag: None,
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(2),
        city_tag: Some("Athens"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(3),
        city_tag: Some("Moscow"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(5),
        city_tag: Some("Karachi"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(6),
        city_tag: Some("Dhaka"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(7),
        city_tag: Some("Bangkok"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(11),
        city_tag: None,
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(12),
        city_tag: Some("Auckland"),
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(13),
        city_tag: None,
    },
    TimeZonePreset {
        zone: ChartTimeZone::UtcOffsetHours(14),
        city_tag: None,
    },
];

pub fn system_utc_offset() -> UtcOffset {
    let tz = TimeZone::system();
    let offset = tz.to_offset(Timestamp::now());
    UtcOffset::from_whole_seconds(offset.seconds()).unwrap_or(UtcOffset::UTC)
}

pub fn resolve_utc_offset(zone: ChartTimeZone) -> UtcOffset {
    match zone {
        ChartTimeZone::Local => system_utc_offset(),
        ChartTimeZone::UtcOffsetHours(hours) => {
            UtcOffset::from_hms(hours.clamp(-12, 14), 0, 0).unwrap_or(UtcOffset::UTC)
        }
    }
}

pub fn format_utc_offset(offset: UtcOffset) -> SmolStr {
    let (h, m, _) = offset.as_hms();
    if m == 0 {
        if h >= 0 {
            format_smolstr!("UTC+{h}")
        } else {
            format_smolstr!("UTC{h}")
        }
    } else if h >= 0 {
        format_smolstr!("UTC+{h}:{:02}", m.unsigned_abs())
    } else {
        format_smolstr!("UTC{h}:{:02}", m.unsigned_abs())
    }
}

pub fn format_timezone_button_label(zone: ChartTimeZone) -> SmolStr {
    format_utc_offset(resolve_utc_offset(zone))
}

pub fn format_timezone_preset_label(preset: TimeZonePreset, local_prefix: &str) -> SmolStr {
    match preset.zone {
        ChartTimeZone::Local => {
            let off = format_utc_offset(system_utc_offset());
            format_smolstr!("{local_prefix} ({off})")
        }
        ChartTimeZone::UtcOffsetHours(h) => {
            let off = format_utc_offset(resolve_utc_offset(ChartTimeZone::UtcOffsetHours(h)));
            match preset.city_tag {
                Some(city) => format_smolstr!("{off} · {city}"),
                None => off,
            }
        }
    }
}

pub fn now_unix_ms() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

pub fn format_date_time_inputs(ts_ms: i64, offset: UtcOffset) -> (SmolStr, SmolStr) {
    let Some(dt) = millis_to_offset(ts_ms, offset) else {
        return (
            SmolStr::new_static("1970-01-01"),
            SmolStr::new_static("00:00"),
        );
    };
    (
        format_smolstr!("{:04}-{:02}-{:02}", dt.year(), dt.month() as u8, dt.day()),
        format_smolstr!("{:02}:{:02}", dt.hour(), dt.minute()),
    )
}

pub fn parse_go_to_datetime(date_str: &str, time_str: &str, offset: UtcOffset) -> Option<i64> {
    let date_trim = date_str.trim();
    let mut dparts = date_trim.split('-');
    let year: i32 = dparts.next()?.parse().ok()?;
    let month_u8: u8 = dparts.next()?.parse().ok()?;
    let day: u8 = dparts.next()?.parse().ok()?;
    if dparts.next().is_some() {
        return None;
    }
    let month = Month::try_from(month_u8).ok()?;
    let date = Date::from_calendar_date(year, month, day).ok()?;

    let time_trim = time_str.trim();
    let (hour, minute, second) = if time_trim.is_empty() {
        (0u8, 0u8, 0u8)
    } else {
        let mut tparts = time_trim.split(':');
        let h: u8 = tparts.next()?.parse().ok()?;
        let m: u8 = tparts.next()?.parse().ok()?;
        let s: u8 = match tparts.next() {
            Some(sec) => sec.parse().ok()?,
            None => 0,
        };
        if tparts.next().is_some() {
            return None;
        }
        (h, m, s)
    };
    let time = Time::from_hms(hour, minute, second).ok()?;
    let dt = PrimitiveDateTime::new(date, time).assume_offset(offset);
    Some((dt.unix_timestamp_nanos() / 1_000_000) as i64)
}

pub const fn timeframe_millis(timeframe: TimeFrame) -> i64 {
    match timeframe {
        TimeFrame::Second1 => 1_000,
        TimeFrame::Minute1 => 60_000,
        TimeFrame::Minute2 => 120_000,
        TimeFrame::Minute3 => 180_000,
        TimeFrame::Minute5 => 300_000,
        TimeFrame::Minute10 => 600_000,
        TimeFrame::Minute15 => 900_000,
        TimeFrame::Minute20 => 1_200_000,
        TimeFrame::Minute30 => 1_800_000,
        TimeFrame::Minute45 => 2_700_000,
        TimeFrame::Hour1 => 3_600_000,
        TimeFrame::Hour2 => 7_200_000,
        TimeFrame::Hour3 => 10_800_000,
        TimeFrame::Hour4 => 14_400_000,
        TimeFrame::Hour6 => 21_600_000,
        TimeFrame::Hour8 => 28_800_000,
        TimeFrame::Hour12 => 43_200_000,
        TimeFrame::Day1 => 86_400_000,
        TimeFrame::Day2 => 172_800_000,
        TimeFrame::Day3 => 259_200_000,
        TimeFrame::Week1 => 604_800_000,
        TimeFrame::Month1 => 2_592_000_000,
        TimeFrame::Month3 | TimeFrame::Quarter1 => 7_776_000_000,
        TimeFrame::Year1 => 31_536_000_000,
    }
}

pub fn format_axis_tick(
    ts_ms: i64,
    timeframe: TimeFrame,
    offset: UtcOffset,
    prev_day: Option<(i32, u8, u8)>,
) -> (SmolStr, Option<(i32, u8, u8)>) {
    let Some(dt) = millis_to_offset(ts_ms, offset) else {
        return (SmolStr::new_static("--"), prev_day);
    };
    let day_key = (dt.year(), dt.month() as u8, dt.day());
    let label = match timeframe {
        TimeFrame::Second1 => {
            format_smolstr!("{:02}:{:02}:{:02}", dt.hour(), dt.minute(), dt.second())
        }
        TimeFrame::Minute1
        | TimeFrame::Minute2
        | TimeFrame::Minute3
        | TimeFrame::Minute5
        | TimeFrame::Minute10
        | TimeFrame::Minute15
        | TimeFrame::Minute20
        | TimeFrame::Minute30
        | TimeFrame::Minute45
        | TimeFrame::Hour1
        | TimeFrame::Hour2
        | TimeFrame::Hour3
        | TimeFrame::Hour4
        | TimeFrame::Hour6
        | TimeFrame::Hour8
        | TimeFrame::Hour12 => {
            if prev_day == Some(day_key) {
                format_smolstr!("{:02}:{:02}", dt.hour(), dt.minute())
            } else {
                format_smolstr!(
                    "{:02}-{:02} {:02}:{:02}",
                    dt.month() as u8,
                    dt.day(),
                    dt.hour(),
                    dt.minute()
                )
            }
        }
        TimeFrame::Day1 | TimeFrame::Day2 | TimeFrame::Day3 | TimeFrame::Week1 => {
            format_smolstr!("{:04}-{:02}-{:02}", dt.year(), dt.month() as u8, dt.day())
        }
        TimeFrame::Month1 | TimeFrame::Month3 | TimeFrame::Quarter1 | TimeFrame::Year1 => {
            format_smolstr!("{:04}-{:02}", dt.year(), dt.month() as u8)
        }
    };
    (label, Some(day_key))
}

pub fn format_hover_timestamp(ts_ms: i64, timeframe: TimeFrame, offset: UtcOffset) -> SmolStr {
    let Some(dt) = millis_to_offset(ts_ms, offset) else {
        return SmolStr::new_static("--");
    };
    match timeframe {
        TimeFrame::Second1 => format_smolstr!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            dt.year(),
            dt.month() as u8,
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second()
        ),
        TimeFrame::Day1
        | TimeFrame::Day2
        | TimeFrame::Day3
        | TimeFrame::Week1
        | TimeFrame::Month1
        | TimeFrame::Month3
        | TimeFrame::Quarter1
        | TimeFrame::Year1 => {
            format_smolstr!("{:04}-{:02}-{:02}", dt.year(), dt.month() as u8, dt.day())
        }
        _ => format_smolstr!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            dt.year(),
            dt.month() as u8,
            dt.day(),
            dt.hour(),
            dt.minute()
        ),
    }
}

pub fn close_countdown_remaining_secs(last_ts_ms: i64, timeframe: TimeFrame) -> i64 {
    close_countdown_remaining_secs_at(last_ts_ms, timeframe, now_unix_ms())
}

pub fn close_countdown_remaining_secs_at(
    last_ts_ms: i64,
    timeframe: TimeFrame,
    now_ms: i64,
) -> i64 {
    let close_ms = last_ts_ms.saturating_add(timeframe_millis(timeframe));
    close_ms.saturating_sub(now_ms).max(0) / 1_000
}

pub fn format_countdown_secs(remaining_s: i64) -> SmolStr {
    let remaining_s = remaining_s.max(0);
    let days = remaining_s / 86_400;
    let hours = (remaining_s % 86_400) / 3_600;
    let mins = (remaining_s % 3_600) / 60;
    let secs = remaining_s % 60;
    if days > 0 {
        format_smolstr!("{days}d {hours:02}h")
    } else if hours > 0 {
        format_smolstr!("{hours:02}:{mins:02}:{secs:02}")
    } else {
        format_smolstr!("{mins:02}:{secs:02}")
    }
}

pub fn format_close_countdown(last_ts_ms: i64, timeframe: TimeFrame) -> SmolStr {
    format_close_countdown_at(last_ts_ms, timeframe, now_unix_ms())
}

pub fn format_close_countdown_at(last_ts_ms: i64, timeframe: TimeFrame, now_ms: i64) -> SmolStr {
    format_countdown_secs(close_countdown_remaining_secs_at(
        last_ts_ms, timeframe, now_ms,
    ))
}

fn millis_to_offset(ts_ms: i64, offset: UtcOffset) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ts_ms) * 1_000_000)
        .ok()
        .map(|dt| dt.to_offset(offset))
}
