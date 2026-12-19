use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt,
    sync::Arc,
};

use data_core::{error::LocalizedError as _, stream::StreamCloseReason};
use i18n::t;
use kytrix_model::{
    domains::{CalendarDate, CryptoEtfSnapshot, EtfAsset as ModelEtfAsset},
    error::KytrixError,
};
use serde::{Deserialize, Serialize};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{Date, Month};
use ui::kit::icon::IconName;
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

pub const MAX_ETF_DAYS_PER_ASSET: usize = 16_384;

const NOT_A_READING: SmolStr = SmolStr::new_static("--");

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum EtfAsset {
    #[default]
    #[serde(rename = "btc")]
    Btc,
    #[serde(rename = "eth")]
    Eth,
    #[serde(rename = "sol")]
    Sol,
    #[serde(rename = "hype")]
    Hype,
}

impl EtfAsset {
    pub const ALL: [Self; 4] = [Self::Btc, Self::Eth, Self::Sol, Self::Hype];

    pub const fn from_model(asset: ModelEtfAsset) -> Self {
        match asset {
            ModelEtfAsset::Btc => Self::Btc,
            ModelEtfAsset::Eth => Self::Eth,
            ModelEtfAsset::Sol => Self::Sol,
            ModelEtfAsset::Hype => Self::Hype,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Btc => 0,
            Self::Eth => 1,
            Self::Sol => 2,
            Self::Hype => 3,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Btc => "BTC",
            Self::Eth => "ETH",
            Self::Sol => "SOL",
            Self::Hype => "HYPE",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Btc => "btc",
            Self::Eth => "eth",
            Self::Sol => "sol",
            Self::Hype => "hype",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum EtfWindow {
    #[default]
    #[serde(rename = "days_30")]
    Days30,
    #[serde(rename = "days_90")]
    Days90,
    #[serde(rename = "days_180")]
    Days180,
    #[serde(rename = "days_360")]
    Days360,
    #[serde(rename = "all")]
    All,
}

impl EtfWindow {
    pub const ALL: [Self; 5] = [
        Self::Days30,
        Self::Days90,
        Self::Days180,
        Self::Days360,
        Self::All,
    ];

    pub const fn day_limit(self) -> Option<usize> {
        match self {
            Self::Days30 => Some(30),
            Self::Days90 => Some(90),
            Self::Days180 => Some(180),
            Self::Days360 => Some(360),
            Self::All => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Days30 => "days_30",
            Self::Days90 => "days_90",
            Self::Days180 => "days_180",
            Self::Days360 => "days_360",
            Self::All => "all",
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        match self.day_limit() {
            Some(count) => t!(lang.translate(), "widget.crypto_etf.days", count = count),
            None => lang.text("widget.crypto_etf.all"),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum EtfFundSelection {
    #[default]
    #[serde(rename = "all")]
    All,
    #[serde(rename = "named")]
    Named(SmolStr),
}

impl EtfFundSelection {
    pub fn localized_label(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::All => lang.text("widget.crypto_etf.all"),
            Self::Named(ticker) => ticker.clone(),
        }
    }

    pub const fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EtfDay {
    pub date: Date,
    pub fund_flows: Arc<[Option<f64>]>,
    pub total_flow: f64,
    pub net_assets: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EtfDataset {
    pub asset: EtfAsset,
    pub funds: Arc<[SmolStr]>,
    pub days: Arc<[EtfDay]>,
}

impl EtfDataset {
    pub fn empty(asset: EtfAsset) -> Self {
        Self {
            asset,
            funds: Arc::from([]),
            days: Arc::from([]),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.days.is_empty()
    }

    pub fn days_for_window(&self, window: EtfWindow) -> &[EtfDay] {
        let start = window
            .day_limit()
            .map_or(0, |limit| self.days.len().saturating_sub(limit));
        &self.days[start..]
    }

    pub fn fund_index(&self, name: &str) -> Option<usize> {
        self.funds.iter().position(|fund| fund == name)
    }

    pub fn flow_for(&self, day: &EtfDay, selection: &EtfFundSelection) -> Option<f64> {
        match selection {
            EtfFundSelection::All => Some(day.total_flow),
            EtfFundSelection::Named(name) => self
                .fund_index(name.as_str())
                .and_then(|idx| day.fund_flows.get(idx).copied().flatten()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EtfSnapshot {
    pub datasets: [Arc<EtfDataset>; 4],
    pub timestamp: i64,
}

impl EtfSnapshot {
    pub fn dataset(&self, asset: EtfAsset) -> Arc<EtfDataset> {
        Arc::clone(&self.datasets[asset.index()])
    }

    pub fn is_empty(&self) -> bool {
        self.datasets.iter().all(|ds| ds.is_empty())
    }

    pub fn from_model(data: CryptoEtfSnapshot) -> Result<Self, EtfParseError> {
        let mut datasets = [
            Arc::new(EtfDataset::empty(EtfAsset::Btc)),
            Arc::new(EtfDataset::empty(EtfAsset::Eth)),
            Arc::new(EtfDataset::empty(EtfAsset::Sol)),
            Arc::new(EtfDataset::empty(EtfAsset::Hype)),
        ];

        for table in data.assets {
            let asset = EtfAsset::from_model(table.asset);
            if table.rows.len() > MAX_ETF_DAYS_PER_ASSET {
                return Err(EtfParseError::TooManyRows {
                    asset,
                    maximum: MAX_ETF_DAYS_PER_ASSET,
                });
            }
            if table.rows.is_empty() {
                datasets[asset.index()] = Arc::new(EtfDataset::empty(asset));
                continue;
            }

            let ticker_count = table.tickers.len();
            let mut present_mask = vec![false; ticker_count];
            let mut parsed_days: BTreeMap<Date, (Vec<Option<f64>>, f64)> = BTreeMap::new();

            for row in table.rows {
                let date = parse_calendar_date(asset, row.date)?;
                if row.values.len() != ticker_count {
                    return Err(EtfParseError::ColumnMismatch { asset, date });
                }
                let mut computed_sum = 0.0f64;
                for (idx, &val) in row.values.iter().enumerate() {
                    if let Some(v) = val {
                        if !v.is_finite() {
                            return Err(EtfParseError::NonFiniteTotal { asset, date });
                        }
                        present_mask[idx] = true;
                        computed_sum += v;
                        if !computed_sum.is_finite() {
                            return Err(EtfParseError::NonFiniteTotal { asset, date });
                        }
                    }
                }
                let total_flow = match row.total {
                    Some(total) => {
                        if !total.is_finite() {
                            return Err(EtfParseError::NonFiniteTotal { asset, date });
                        }
                        total
                    }
                    None => computed_sum,
                };
                match parsed_days.entry(date) {
                    Entry::Occupied(_) => return Err(EtfParseError::DuplicateDate { asset, date }),
                    Entry::Vacant(entry) => {
                        entry.insert((row.values, total_flow));
                    }
                }
            }

            let any_present = present_mask.iter().any(|&present| present);
            let mut active_indices = Vec::with_capacity(ticker_count);
            let mut funds = Vec::with_capacity(ticker_count);
            for (idx, ticker) in table.tickers.into_iter().enumerate() {
                if !any_present || present_mask[idx] {
                    active_indices.push(idx);
                    funds.push(ticker);
                }
            }

            let mut cumulative = 0.0f64;
            let mut days = Vec::with_capacity(parsed_days.len());
            for (date, (values, total_flow)) in parsed_days {
                cumulative += total_flow;
                if !cumulative.is_finite() {
                    return Err(EtfParseError::NonFiniteAssets { asset, date });
                }
                let fund_flows: Arc<[Option<f64>]> = active_indices
                    .iter()
                    .map(|&idx| values[idx])
                    .collect::<Vec<_>>()
                    .into();
                days.push(EtfDay {
                    date,
                    fund_flows,
                    total_flow,
                    net_assets: cumulative,
                });
            }

            datasets[asset.index()] = Arc::new(EtfDataset {
                asset,
                funds: funds.into(),
                days: days.into(),
            });
        }

        Ok(Self {
            datasets,
            timestamp: data.updated_at_ms.as_i64(),
        })
    }
}

fn parse_calendar_date(asset: EtfAsset, date: CalendarDate) -> Result<Date, EtfParseError> {
    let invalid = || EtfParseError::InvalidDate {
        asset,
        value: format_smolstr!("{:04}-{:02}-{:02}", date.year, date.month, date.day),
    };
    let month = Month::try_from(date.month).map_err(|_| invalid())?;
    Date::from_calendar_date(i32::from(date.year), month, date.day).map_err(|_| invalid())
}

#[derive(Clone, Debug)]
pub struct EtfWarm {
    pub account_id: SmolStr,
    pub snapshot: Arc<EtfSnapshot>,
    pub asset: EtfAsset,
    pub fund: EtfFundSelection,
    pub window: EtfWindow,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum EtfParseError {
    #[error("invalid {asset:?} ETF trading date `{value}`")]
    InvalidDate { asset: EtfAsset, value: SmolStr },
    #[error("duplicate {asset:?} ETF trading date `{date}`")]
    DuplicateDate { asset: EtfAsset, date: Date },
    #[error("{asset:?} ETF response exceeds {maximum}-day limit")]
    TooManyRows { asset: EtfAsset, maximum: usize },
    #[error("{asset:?} ETF row column count mismatch on `{date}`")]
    ColumnMismatch { asset: EtfAsset, date: Date },
    #[error("{asset:?} ETF total flow became non-finite on `{date}`")]
    NonFiniteTotal { asset: EtfAsset, date: Date },
    #[error("{asset:?} ETF net assets became non-finite on `{date}`")]
    NonFiniteAssets { asset: EtfAsset, date: Date },
}

impl EtfParseError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidDate { .. } => "invalid_date",
            Self::DuplicateDate { .. } => "duplicate_date",
            Self::TooManyRows { .. } => "too_many_rows",
            Self::ColumnMismatch { .. } => "column_mismatch",
            Self::NonFiniteTotal { .. } | Self::NonFiniteAssets { .. } => "non_finite",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let tr = lang.translate();
        match self {
            Self::InvalidDate { value, .. } => {
                t!(tr, "error.crypto_etf.invalid_date", value = value.as_str())
            }
            Self::DuplicateDate { date, .. } => t!(
                tr,
                "error.crypto_etf.duplicate_date",
                value = format_header_date(*date)
            ),
            Self::TooManyRows { maximum, .. } => {
                t!(tr, "error.crypto_etf.too_many_rows", maximum = maximum)
            }
            Self::ColumnMismatch { .. } => lang.text("error.kytrix.invalid_argument"),
            Self::NonFiniteTotal { .. } | Self::NonFiniteAssets { .. } => {
                lang.text("error.crypto_etf.non_finite")
            }
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum EtfError {
    #[error("the current account is not entitled to crypto ETF data")]
    EntitlementRequired,
    #[error("the crypto ETF service is unavailable")]
    Unavailable,
    #[error("the crypto ETF request failed: {0}")]
    Service(KytrixError),
    #[error("the crypto ETF stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
    #[error("the crypto ETF payload was invalid: {0}")]
    Parse(#[from] EtfParseError),
}

impl From<KytrixError> for EtfError {
    fn from(error: KytrixError) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl From<StreamCloseReason> for EtfError {
    fn from(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }
}

impl EtfError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Parse(parse) => parse.code(),
            Self::StreamClosed(reason) => reason.i18n_key(),
            Self::Service(service) => {
                let key = service.i18n_key();
                key.strip_prefix("error.kytrix.").unwrap_or(key)
            }
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(
            self,
            Self::EntitlementRequired | Self::Service(KytrixError::EntitlementRequired)
        )
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::EntitlementRequired => {
                localize_kytrix_error(&KytrixError::EntitlementRequired, lang)
            }
            Self::Unavailable => lang.text("error.crypto_etf.stream_unavailable"),
            Self::StreamClosed(reason) => lang.text(reason.i18n_key()),
            Self::Parse(parse) => parse.localized_message(lang),
            Self::Service(service) => localize_kytrix_error(service, lang),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

fn localize_kytrix_error(error: &KytrixError, lang: &LanguageState) -> SmolStr {
    let key = error.i18n_key();
    let detail: &dyn fmt::Display = match error {
        KytrixError::Network { reason }
        | KytrixError::Protocol { reason }
        | KytrixError::InvalidArgument { reason } => reason,
        other => other,
    };
    let args: &[(&str, &dyn fmt::Display)] = &[("detail", detail)];
    let translate = lang.translate();
    if let Some(text) = translate.try_format(key, args) {
        return text;
    }
    if let Some(suffix) = key.strip_prefix("error.kytrix.") {
        let server_key = format_smolstr!("error.kytrix.server_{suffix}");
        if let Some(text) = translate.try_format(server_key.as_str(), args) {
            return text;
        }
    }
    lang.text(key)
}

pub fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.crypto_etf.logged_out");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}

pub fn empty_data_notice(lang: &LanguageState) -> NoticeSpec {
    NoticeSpec::new(LocalizedText::literal(
        lang.text("error.crypto_etf.no_data"),
    ))
    .with_icon(Some(IconName::Info))
}

pub fn strip_paragraph_markup(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    let without_open = trimmed
        .strip_prefix("<p align=\"center\">")
        .or_else(|| trimmed.strip_prefix("<p>"))
        .unwrap_or(trimmed);
    let without_close = without_open.strip_suffix("</p>").unwrap_or(without_open);
    SmolStr::new(without_close.trim())
}

pub fn format_money(millions: f64) -> SmolStr {
    if !millions.is_finite() {
        return NOT_A_READING;
    }
    let abs = millions.abs();
    let (scaled, suffix) = if abs >= 1_000_000.0 {
        (millions / 1_000_000.0, "T")
    } else if abs >= 1_000.0 {
        (millions / 1_000.0, "B")
    } else {
        (millions, "M")
    };
    if scaled < 0.0 {
        format_smolstr!("-${:.2}{}", scaled.abs(), suffix)
    } else {
        format_smolstr!("${:.2}{}", scaled, suffix)
    }
}

pub fn format_signed_money(millions: f64) -> SmolStr {
    if !millions.is_finite() {
        return NOT_A_READING;
    }
    let abs_text = format_money(millions.abs());
    if millions > 0.0 {
        format_smolstr!("+{abs_text}")
    } else if millions < 0.0 {
        format_smolstr!("-{abs_text}")
    } else {
        abs_text
    }
}

pub fn format_axis_tick(value: f64, step: f64) -> SmolStr {
    if !value.is_finite() {
        return NOT_A_READING;
    }
    let clean = if value.abs() < 1e-9 { 0.0 } else { value };
    let abs = clean.abs();
    if abs >= 1_000_000.0 {
        let scaled = clean / 1_000_000.0;
        return format_compact_suffix(scaled, "T");
    }
    if abs >= 10_000.0 {
        let scaled = clean / 1_000.0;
        return format_compact_suffix(scaled, "B");
    }
    let abs_step = step.abs();
    let precision = if abs_step >= 1.0 {
        0
    } else {
        (-abs_step.log10()).ceil().clamp(1.0, 2.0) as usize
    };
    format_smolstr!("{clean:.precision$}")
}

fn format_compact_suffix(value: f64, suffix: &str) -> SmolStr {
    let rounded = (value * 10.0).round() / 10.0;
    if (rounded - rounded.round()).abs() < 1e-6 {
        format_smolstr!("{:.0}{suffix}", rounded)
    } else {
        format_smolstr!("{rounded:.1}{suffix}")
    }
}

pub fn format_header_date(date: Date) -> SmolStr {
    format_smolstr!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

pub fn format_short_date(date: Date) -> SmolStr {
    format_smolstr!("{:02}-{:02}", u8::from(date.month()), date.day())
}

pub fn flow_caption(lang: &LanguageState, value: f64, name: &str) -> SmolStr {
    let tr = lang.translate();
    if value > 0.0 {
        t!(tr, "widget.crypto_etf.net_inflow", name = name)
    } else if value < 0.0 {
        t!(tr, "widget.crypto_etf.net_outflow", name = name)
    } else {
        t!(tr, "widget.crypto_etf.net_flow", name = name)
    }
}
