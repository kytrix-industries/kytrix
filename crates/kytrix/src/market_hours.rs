use jiff::{Timestamp, civil::Weekday, tz::TimeZone};
use smol_str::{SmolStr, format_smolstr};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum EquityRegion {
    Americas,
    Europe,
    Asia,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MarketSessionStatus {
    Pre,
    Open,
    Lunch,
    Post,
    Overnight,
    Closed,
}

impl MarketSessionStatus {
    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Pre => "shell.market_hours.pre",
            Self::Open => "shell.market_hours.open",
            Self::Lunch => "shell.market_hours.lunch",
            Self::Post => "shell.market_hours.post",
            Self::Overnight => "shell.market_hours.overnight",
            Self::Closed => "shell.market_hours.closed",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegionSessionSnapshot {
    pub region: EquityRegion,
    pub status: MarketSessionStatus,
    pub local_time: SmolStr,
    pub tz_abbr: SmolStr,
    pub minutes_until_next: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GlobalSessionsSnapshot {
    pub americas: RegionSessionSnapshot,
    pub europe: RegionSessionSnapshot,
    pub asia: RegionSessionSnapshot,
    pub utc_clock: SmolStr,
}

pub fn evaluate_global_sessions(now: Timestamp) -> GlobalSessionsSnapshot {
    let utc = now.to_zoned(TimeZone::UTC);
    let utc_clock = format_smolstr!(
        "UTC {:02}:{:02}:{:02}",
        utc.hour(),
        utc.minute(),
        utc.second()
    );
    GlobalSessionsSnapshot {
        americas: eval_americas(now),
        europe: eval_europe(now),
        asia: eval_asia(now),
        utc_clock,
    }
}

fn eval_americas(now: Timestamp) -> RegionSessionSnapshot {
    let tz = TimeZone::get("America/New_York").unwrap_or(TimeZone::UTC);
    let z = now.to_zoned(tz);
    let wd = z.weekday();
    let mins = u32::from(z.hour().max(0) as u8) * 60 + u32::from(z.minute().max(0) as u8);
    let (status, next) = match wd {
        Weekday::Saturday => (MarketSessionStatus::Closed, None),
        Weekday::Sunday => {
            if mins >= 20 * 60 {
                (MarketSessionStatus::Overnight, Some(28 * 60 - mins))
            } else {
                (MarketSessionStatus::Closed, Some(20 * 60 - mins))
            }
        }
        Weekday::Monday => {
            if mins < 4 * 60 {
                (MarketSessionStatus::Overnight, Some(4 * 60 - mins))
            } else if mins < 9 * 60 + 30 {
                (MarketSessionStatus::Pre, Some(9 * 60 + 30 - mins))
            } else if mins < 16 * 60 {
                (MarketSessionStatus::Open, Some(16 * 60 - mins))
            } else if mins < 20 * 60 {
                (MarketSessionStatus::Post, Some(20 * 60 - mins))
            } else {
                (MarketSessionStatus::Overnight, Some(28 * 60 - mins))
            }
        }
        Weekday::Tuesday | Weekday::Wednesday | Weekday::Thursday => {
            if mins < 4 * 60 {
                (MarketSessionStatus::Overnight, Some(4 * 60 - mins))
            } else if mins < 9 * 60 + 30 {
                (MarketSessionStatus::Pre, Some(9 * 60 + 30 - mins))
            } else if mins < 16 * 60 {
                (MarketSessionStatus::Open, Some(16 * 60 - mins))
            } else if mins < 20 * 60 {
                (MarketSessionStatus::Post, Some(20 * 60 - mins))
            } else {
                (MarketSessionStatus::Overnight, Some(28 * 60 - mins))
            }
        }
        Weekday::Friday => {
            if mins < 4 * 60 {
                (MarketSessionStatus::Overnight, Some(4 * 60 - mins))
            } else if mins < 9 * 60 + 30 {
                (MarketSessionStatus::Pre, Some(9 * 60 + 30 - mins))
            } else if mins < 16 * 60 {
                (MarketSessionStatus::Open, Some(16 * 60 - mins))
            } else if mins < 20 * 60 {
                (MarketSessionStatus::Post, Some(20 * 60 - mins))
            } else {
                (MarketSessionStatus::Closed, None)
            }
        }
    };
    let tz_abbr = if z.offset().seconds() == -4 * 3600 {
        SmolStr::new_static("EDT")
    } else {
        SmolStr::new_static("EST")
    };
    RegionSessionSnapshot {
        region: EquityRegion::Americas,
        status,
        local_time: format_smolstr!("{:02}:{:02}", z.hour(), z.minute()),
        tz_abbr,
        minutes_until_next: next,
    }
}

fn eval_europe(now: Timestamp) -> RegionSessionSnapshot {
    let tz = TimeZone::get("Europe/London").unwrap_or(TimeZone::UTC);
    let z = now.to_zoned(tz);
    let wd = z.weekday();
    let mins = u32::from(z.hour().max(0) as u8) * 60 + u32::from(z.minute().max(0) as u8);
    let (status, next) = match wd {
        Weekday::Saturday | Weekday::Sunday => (MarketSessionStatus::Closed, None),
        _ => {
            if mins < 8 * 60 {
                (MarketSessionStatus::Closed, Some(8 * 60 - mins))
            } else if mins < 16 * 60 + 30 {
                (MarketSessionStatus::Open, Some(16 * 60 + 30 - mins))
            } else {
                (MarketSessionStatus::Closed, None)
            }
        }
    };
    let tz_abbr = if z.offset().seconds() == 3600 {
        SmolStr::new_static("BST")
    } else {
        SmolStr::new_static("GMT")
    };
    RegionSessionSnapshot {
        region: EquityRegion::Europe,
        status,
        local_time: format_smolstr!("{:02}:{:02}", z.hour(), z.minute()),
        tz_abbr,
        minutes_until_next: next,
    }
}

fn eval_asia(now: Timestamp) -> RegionSessionSnapshot {
    let hk_tz = TimeZone::get("Asia/Hong_Kong").unwrap_or(TimeZone::UTC);
    let jp_tz = TimeZone::get("Asia/Tokyo").unwrap_or(TimeZone::UTC);
    let hk = now.to_zoned(hk_tz);
    let jp = now.to_zoned(jp_tz);
    let hk_wd = hk.weekday();
    let jp_wd = jp.weekday();

    let hk_mins = u32::from(hk.hour().max(0) as u8) * 60 + u32::from(hk.minute().max(0) as u8);
    let jp_mins = u32::from(jp.hour().max(0) as u8) * 60 + u32::from(jp.minute().max(0) as u8);

    let hk_weekday = !matches!(hk_wd, Weekday::Saturday | Weekday::Sunday);
    let jp_weekday = !matches!(jp_wd, Weekday::Saturday | Weekday::Sunday);

    let hk_open = hk_weekday
        && ((9 * 60 + 30..12 * 60).contains(&hk_mins) || (13 * 60..16 * 60).contains(&hk_mins));
    let jp_open = jp_weekday
        && ((9 * 60..11 * 60 + 30).contains(&jp_mins)
            || (12 * 60 + 30..15 * 60 + 30).contains(&jp_mins));
    let hk_lunch = hk_weekday && (12 * 60..13 * 60).contains(&hk_mins);
    let jp_lunch = jp_weekday && (11 * 60 + 30..12 * 60 + 30).contains(&jp_mins);

    let (status, next) = if hk_open {
        let remain = if hk_mins < 12 * 60 {
            Some(12 * 60 - hk_mins)
        } else {
            Some(16 * 60 - hk_mins)
        };
        (MarketSessionStatus::Open, remain)
    } else if hk_lunch {
        (MarketSessionStatus::Lunch, Some(13 * 60 - hk_mins))
    } else if jp_open {
        let remain = if jp_mins < 11 * 60 + 30 {
            Some(11 * 60 + 30 - jp_mins)
        } else {
            Some(15 * 60 + 30 - jp_mins)
        };
        (MarketSessionStatus::Open, remain)
    } else if jp_lunch {
        (MarketSessionStatus::Lunch, Some(12 * 60 + 30 - jp_mins))
    } else if hk_weekday && hk_mins < 9 * 60 + 30 {
        (MarketSessionStatus::Closed, Some(9 * 60 + 30 - hk_mins))
    } else {
        (MarketSessionStatus::Closed, None)
    };

    RegionSessionSnapshot {
        region: EquityRegion::Asia,
        status,
        local_time: format_smolstr!("{:02}:{:02}", hk.hour(), hk.minute()),
        tz_abbr: SmolStr::new_static("HKT"),
        minutes_until_next: next,
    }
}

pub fn format_countdown(mins: u32) -> SmolStr {
    let h = mins / 60;
    let m = mins % 60;
    if h > 0 {
        format_smolstr!("{h}h {m:02}m")
    } else {
        format_smolstr!("{m}m")
    }
}
