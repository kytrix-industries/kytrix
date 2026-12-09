use market_participants_connector::market::timeframe::TimeFrame;
use smol_str::{SmolStr, format_smolstr};
use time::{OffsetDateTime, UtcOffset};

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

pub fn format_close_countdown(last_ts_ms: i64, timeframe: TimeFrame) -> Option<SmolStr> {
    let now_ms = (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64;
    let close_ms = last_ts_ms.saturating_add(timeframe_millis(timeframe));
    let remaining_s = (close_ms - now_ms) / 1_000;
    if remaining_s <= 0 {
        return None;
    }
    let days = remaining_s / 86_400;
    let hours = (remaining_s % 86_400) / 3_600;
    let mins = (remaining_s % 3_600) / 60;
    let secs = remaining_s % 60;
    if days > 0 {
        Some(format_smolstr!("{days}d {hours:02}h"))
    } else if hours > 0 {
        Some(format_smolstr!("{hours:02}:{mins:02}:{secs:02}"))
    } else {
        Some(format_smolstr!("{mins:02}:{secs:02}"))
    }
}

fn millis_to_offset(ts_ms: i64, offset: UtcOffset) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ts_ms) * 1_000_000)
        .ok()
        .map(|dt| dt.to_offset(offset))
}
