use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::Arc,
    time::{Duration, Instant},
};

use i18n::t_smol;
use kytrix_proto::types::v1 as proto_types;
use kytrix_service_provider::service::engine::{ErrorCode, KytrixServiceError};
use serde::{Deserialize, Serialize};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{Date, Month};
use ui_kit::kit::IconName;
use widget::prelude::{FailureSpec, LanguageState, LocalizedText, NoticeSpec};

pub const REFRESH_INTERVAL: Duration = Duration::from_secs(8 * 60 * 60);
pub const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_ETF_DAYS_PER_ASSET: usize = 16_384;

const NOT_A_READING: SmolStr = SmolStr::new_static("--");

const BTC_FUNDS: [&str; 12] = [
    "IBIT", "FBTC", "BITB", "ARKB", "BTCO", "EZBC", "BRRR", "HODL", "BTCW", "MSBT", "GBTC", "BTC",
];
const ETH_FUNDS: [&str; 10] = [
    "ETHA", "ETHB", "FETH", "ETHW", "TETH", "ETHV", "QETH", "EZET", "ETHE", "ETH",
];
const SOL_FUNDS: [&str; 6] = ["BSOL", "VSOL", "FSOL", "TSOL", "SOEZ", "GSOL"];
const HYPE_FUNDS: [&str; 3] = ["BHYP", "THYP", "HYPG"];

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
            Some(count) => t_smol!(
                lang.translate(),
                "widget.cryptocurrency_etf.days",
                count = count
            ),
            None => lang.text("widget.cryptocurrency_etf.all"),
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
            Self::All => lang.text("widget.cryptocurrency_etf.all"),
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
    pub fund_flows: Arc<[f64]>,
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
                .and_then(|idx| day.fund_flows.get(idx).copied()),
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
}

#[derive(Clone, Debug)]
pub struct EtfWarm {
    pub account_id: SmolStr,
    pub snapshot: Arc<EtfSnapshot>,
    pub asset: EtfAsset,
    pub fund: EtfFundSelection,
    pub window: EtfWindow,
    pub next_refresh_at: Option<Instant>,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum EtfParseError {
    #[error("invalid {asset:?} ETF trading date `{value}`")]
    InvalidDate { asset: EtfAsset, value: SmolStr },
    #[error("duplicate {asset:?} ETF trading date `{date}`")]
    DuplicateDate { asset: EtfAsset, date: Date },
    #[error("{asset:?} ETF response exceeds {maximum}-day limit")]
    TooManyRows { asset: EtfAsset, maximum: usize },
    #[error("invalid {asset:?} ETF number `{value}` on `{date}` for `{fund}`")]
    InvalidNumber {
        asset: EtfAsset,
        date: SmolStr,
        fund: SmolStr,
        value: SmolStr,
    },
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
            Self::InvalidNumber { .. } => "invalid_number",
            Self::NonFiniteTotal { .. } | Self::NonFiniteAssets { .. } => "non_finite",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let tr = lang.translate();
        match self {
            Self::InvalidDate { value, .. } => {
                t_smol!(
                    tr,
                    "error.cryptocurrency_etf.invalid_date",
                    value = value.as_str()
                )
            }
            Self::DuplicateDate { date, .. } => t_smol!(
                tr,
                "error.cryptocurrency_etf.duplicate_date",
                value = format_header_date(*date)
            ),
            Self::TooManyRows { maximum, .. } => t_smol!(
                tr,
                "error.cryptocurrency_etf.too_many_rows",
                maximum = maximum
            ),
            Self::InvalidNumber { value, .. } => t_smol!(
                tr,
                "error.cryptocurrency_etf.invalid_number",
                value = value.as_str()
            ),
            Self::NonFiniteTotal { .. } | Self::NonFiniteAssets { .. } => {
                lang.text("error.cryptocurrency_etf.non_finite")
            }
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum EtfError {
    #[error("the current account is not entitled to cryptocurrency ETF data")]
    EntitlementRequired,
    #[error("the cryptocurrency ETF service is unavailable")]
    Unavailable,
    #[error("the cryptocurrency ETF request timed out after {0:?}")]
    Timeout(Duration),
    #[error("the cryptocurrency ETF request failed: {0}")]
    Service(KytrixServiceError),
    #[error("the cryptocurrency ETF payload was invalid: {0}")]
    Parse(#[from] EtfParseError),
}

impl From<KytrixServiceError> for EtfError {
    fn from(error: KytrixServiceError) -> Self {
        match error {
            KytrixServiceError::Server(ErrorCode::EntitlementRequired) => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl EtfError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Timeout(_) => "timeout",
            Self::Parse(parse) => parse.code(),
            Self::Service(service) => match service {
                KytrixServiceError::InvalidUrl(_) => "invalid_url",
                KytrixServiceError::Connect(_) => "connect",
                KytrixServiceError::Authentication(_) => "authentication",
                KytrixServiceError::Read(_) => "read",
                KytrixServiceError::Write(_) => "write",
                KytrixServiceError::Timeout => "timeout",
                KytrixServiceError::Closed => "closed",
                KytrixServiceError::Protocol(_) => "protocol",
                KytrixServiceError::Disconnected => "disconnected",
                KytrixServiceError::SlowSubscriber => "slow_subscriber",
                KytrixServiceError::AccountChanged => "account_changed",
                KytrixServiceError::RouteChanged => "route_changed",
                KytrixServiceError::Server(code) => match code {
                    ErrorCode::Unspecified => "server_unspecified",
                    ErrorCode::RateLimit => "server_rate_limit",
                    ErrorCode::EntitlementRequired => "entitlement_required",
                    ErrorCode::FinancialIndexTopicLimitExceeded => "server_index_limit",
                    ErrorCode::InvalidTopic => "server_invalid_topic",
                    ErrorCode::AuthenticationUnavailable => "server_authentication_unavailable",
                    ErrorCode::InvalidRequest => "server_invalid_request",
                    ErrorCode::NotReady => "server_not_ready",
                    ErrorCode::InvalidArgument => "server_invalid_argument",
                    ErrorCode::NotFound => "server_not_found",
                    ErrorCode::QuotaExceeded => "server_quota_exceeded",
                    ErrorCode::ProtectedAccount => "server_protected_account",
                    ErrorCode::UpstreamUnavailable => "server_upstream_unavailable",
                    ErrorCode::Timeout => "server_timeout",
                    ErrorCode::MutationUnknown => "server_mutation_unknown",
                    ErrorCode::Protocol => "server_protocol",
                },
            },
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(self, Self::EntitlementRequired)
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::EntitlementRequired => lang.text("error.kytrix.server_entitlement_required"),
            Self::Unavailable => lang.text("error.cryptocurrency_etf.stream_unavailable"),
            Self::Timeout(timeout) => t_smol!(
                lang.translate(),
                "error.cryptocurrency_etf.timeout",
                seconds = timeout.as_secs()
            ),
            Self::Parse(parse) => parse.localized_message(lang),
            Self::Service(service) => localize_kytrix_service_error(service, lang),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

fn localize_kytrix_service_error(error: &KytrixServiceError, lang: &LanguageState) -> SmolStr {
    let translate = lang.translate();
    match error {
        KytrixServiceError::InvalidUrl(detail) => {
            t_smol!(translate, "error.kytrix.invalid_url", detail = detail)
        }
        KytrixServiceError::Connect(detail) => {
            t_smol!(translate, "error.kytrix.connect", detail = detail)
        }
        KytrixServiceError::Authentication(detail) => {
            t_smol!(translate, "error.kytrix.authentication", detail = detail)
        }
        KytrixServiceError::Read(detail) => {
            t_smol!(translate, "error.kytrix.read", detail = detail)
        }
        KytrixServiceError::Write(detail) => {
            t_smol!(translate, "error.kytrix.write", detail = detail)
        }
        KytrixServiceError::Timeout => lang.text("error.kytrix.timeout"),
        KytrixServiceError::Closed => lang.text("error.kytrix.closed"),
        KytrixServiceError::Protocol(detail) => {
            t_smol!(translate, "error.kytrix.protocol", detail = detail)
        }
        KytrixServiceError::Disconnected => lang.text("error.kytrix.disconnected"),
        KytrixServiceError::SlowSubscriber => lang.text("error.kytrix.slow_subscriber"),
        KytrixServiceError::AccountChanged => lang.text("error.kytrix.account_changed"),
        KytrixServiceError::RouteChanged => lang.text("error.kytrix.route_changed"),
        KytrixServiceError::Server(code) => lang.text(match code {
            ErrorCode::Unspecified => "error.kytrix.server_unspecified",
            ErrorCode::RateLimit => "error.kytrix.server_rate_limit",
            ErrorCode::EntitlementRequired => "error.kytrix.server_entitlement_required",
            ErrorCode::FinancialIndexTopicLimitExceeded => "error.kytrix.server_index_limit",
            ErrorCode::InvalidTopic => "error.kytrix.server_invalid_topic",
            ErrorCode::AuthenticationUnavailable => {
                "error.kytrix.server_authentication_unavailable"
            }
            ErrorCode::InvalidRequest => "error.kytrix.server_invalid_request",
            ErrorCode::NotReady => "error.kytrix.server_not_ready",
            ErrorCode::InvalidArgument => "error.kytrix.server_invalid_argument",
            ErrorCode::NotFound => "error.kytrix.server_not_found",
            ErrorCode::QuotaExceeded => "error.kytrix.server_quota_exceeded",
            ErrorCode::ProtectedAccount => "error.kytrix.server_protected_account",
            ErrorCode::UpstreamUnavailable => "error.kytrix.server_upstream_unavailable",
            ErrorCode::Timeout => "error.kytrix.server_timeout",
            ErrorCode::MutationUnknown => "error.kytrix.server_mutation_unknown",
            ErrorCode::Protocol => "error.kytrix.server_protocol",
        }),
    }
}

pub fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.cryptocurrency_etf.logged_out");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}

pub fn empty_data_notice(lang: &LanguageState) -> NoticeSpec {
    NoticeSpec::new(LocalizedText::literal(
        lang.text("error.cryptocurrency_etf.no_data"),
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

pub fn parse_accounting_number(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "-" {
        return Some(0.0);
    }
    let (negative, inner) = if let Some(after_open) = trimmed.strip_prefix('(') {
        let inside = after_open.strip_suffix(')')?.trim();
        if inside.is_empty()
            || inside == "-"
            || inside.contains('(')
            || inside.contains(')')
            || inside.starts_with('-')
            || inside.starts_with('+')
        {
            return None;
        }
        (true, inside)
    } else {
        if trimmed.contains('(') || trimmed.contains(')') {
            return None;
        }
        (false, trimmed)
    };
    let cleaned = inner.replace(',', "");
    if cleaned.is_empty() || cleaned == "-" || cleaned == "+" {
        return None;
    }
    let parsed = cleaned.parse::<f64>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    let signed = if negative { -parsed } else { parsed };
    Some(if signed == 0.0 { 0.0 } else { signed })
}

fn is_missing_cell(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty() || trimmed == "-"
}

fn parse_iso_date(asset: EtfAsset, value: &str) -> Result<Date, EtfParseError> {
    let invalid = || EtfParseError::InvalidDate {
        asset,
        value: SmolStr::new(value),
    };
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes[..4]
            .iter()
            .chain(&bytes[5..7])
            .chain(&bytes[8..])
            .all(u8::is_ascii_digit)
    {
        return Err(invalid());
    }
    let parse_u16 =
        |start: usize, end: usize| value[start..end].parse::<u16>().map_err(|_| invalid());
    let year = i32::from(parse_u16(0, 4)?);
    let month_u8 = u8::try_from(parse_u16(5, 7)?).map_err(|_| invalid())?;
    let month = Month::try_from(month_u8).map_err(|_| invalid())?;
    let day = u8::try_from(parse_u16(8, 10)?).map_err(|_| invalid())?;
    Date::from_calendar_date(year, month, day).map_err(|_| invalid())
}

struct ParsedRow<const N: usize> {
    flows: [f64; N],
    total_flow: f64,
}

fn parse_asset_rows<'a, I, const N: usize>(
    asset: EtfAsset,
    canonical_funds: &[&'static str; N],
    rows: I,
) -> Result<EtfDataset, EtfParseError>
where
    I: IntoIterator<Item = (&'a str, [&'a str; N])>,
{
    let mut parsed_days: BTreeMap<Date, ParsedRow<N>> = BTreeMap::new();
    let mut present_mask = [false; N];

    for (date_text, values) in rows {
        let date = parse_iso_date(asset, date_text)?;
        let mut flows = [0.0f64; N];
        let mut total_flow = 0.0f64;
        for idx in 0..N {
            let raw = values[idx];
            if !is_missing_cell(raw) {
                present_mask[idx] = true;
            }
            let flow =
                parse_accounting_number(raw).ok_or_else(|| EtfParseError::InvalidNumber {
                    asset,
                    date: SmolStr::new(date_text),
                    fund: SmolStr::new_static(canonical_funds[idx]),
                    value: SmolStr::new(raw),
                })?;
            total_flow += flow;
            if !total_flow.is_finite() {
                return Err(EtfParseError::NonFiniteTotal { asset, date });
            }
            flows[idx] = flow;
        }
        let at_capacity = parsed_days.len() == MAX_ETF_DAYS_PER_ASSET;
        match parsed_days.entry(date) {
            Entry::Occupied(_) => return Err(EtfParseError::DuplicateDate { asset, date }),
            Entry::Vacant(entry) => {
                if at_capacity {
                    return Err(EtfParseError::TooManyRows {
                        asset,
                        maximum: MAX_ETF_DAYS_PER_ASSET,
                    });
                }
                entry.insert(ParsedRow { flows, total_flow });
            }
        }
    }

    if parsed_days.is_empty() {
        return Ok(EtfDataset {
            asset,
            funds: Arc::from([]),
            days: Arc::from([]),
        });
    }

    let any_present = present_mask.iter().any(|&present| present);
    let mut active_indices = Vec::with_capacity(N);
    let mut funds = Vec::with_capacity(N);
    for (idx, &ticker) in canonical_funds.iter().enumerate() {
        if !any_present || present_mask[idx] {
            active_indices.push(idx);
            funds.push(SmolStr::new_static(ticker));
        }
    }

    let mut cumulative = 0.0f64;
    let mut days = Vec::with_capacity(parsed_days.len());
    for (date, row) in parsed_days {
        cumulative += row.total_flow;
        if !cumulative.is_finite() {
            return Err(EtfParseError::NonFiniteAssets { asset, date });
        }
        let fund_flows: Arc<[f64]> = active_indices
            .iter()
            .map(|&idx| row.flows[idx])
            .collect::<Vec<_>>()
            .into();
        days.push(EtfDay {
            date,
            fund_flows,
            total_flow: row.total_flow,
            net_assets: cumulative,
        });
    }

    Ok(EtfDataset {
        asset,
        funds: funds.into(),
        days: days.into(),
    })
}

pub fn parse_etf(wire: proto_types::CryptocurrencyEtf) -> Result<EtfSnapshot, EtfParseError> {
    let btc = parse_asset_rows(
        EtfAsset::Btc,
        &BTC_FUNDS,
        wire.btc.iter().map(|(date, row)| {
            (
                date.as_str(),
                [
                    row.ibit.as_str(),
                    row.fbtc.as_str(),
                    row.bitb.as_str(),
                    row.arkb.as_str(),
                    row.btco.as_str(),
                    row.ezbc.as_str(),
                    row.brrr.as_str(),
                    row.hodl.as_str(),
                    row.btcw.as_str(),
                    row.msbt.as_str(),
                    row.gbtc.as_str(),
                    row.btc.as_str(),
                ],
            )
        }),
    )?;
    let eth = parse_asset_rows(
        EtfAsset::Eth,
        &ETH_FUNDS,
        wire.eth.iter().map(|(date, row)| {
            (
                date.as_str(),
                [
                    row.etha.as_str(),
                    row.ethb.as_str(),
                    row.feth.as_str(),
                    row.ethw.as_str(),
                    row.teth.as_str(),
                    row.ethv.as_str(),
                    row.qeth.as_str(),
                    row.ezet.as_str(),
                    row.ethe.as_str(),
                    row.eth.as_str(),
                ],
            )
        }),
    )?;
    let sol = parse_asset_rows(
        EtfAsset::Sol,
        &SOL_FUNDS,
        wire.sol.iter().map(|(date, row)| {
            (
                date.as_str(),
                [
                    row.bsol.as_str(),
                    row.vsol.as_str(),
                    row.fsol.as_str(),
                    row.tsol.as_str(),
                    row.soez.as_str(),
                    row.gsol.as_str(),
                ],
            )
        }),
    )?;
    let hype = parse_asset_rows(
        EtfAsset::Hype,
        &HYPE_FUNDS,
        wire.hype.iter().map(|(date, row)| {
            (
                date.as_str(),
                [row.bhyp.as_str(), row.thyp.as_str(), row.hypg.as_str()],
            )
        }),
    )?;

    Ok(EtfSnapshot {
        datasets: [Arc::new(btc), Arc::new(eth), Arc::new(sol), Arc::new(hype)],
        timestamp: wire.timestamp,
    })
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

pub fn format_countdown(remaining_secs: u64) -> SmolStr {
    if remaining_secs > 60 {
        let total_mins = remaining_secs.div_ceil(60);
        if total_mins >= 60 {
            let hours = total_mins / 60;
            let minutes = total_mins % 60;
            format_smolstr!("{hours}h{minutes:02}m")
        } else {
            format_smolstr!("{total_mins}m")
        }
    } else {
        format_smolstr!("{remaining_secs}s")
    }
}

pub fn flow_caption(lang: &LanguageState, value: f64, name: &str) -> SmolStr {
    let tr = lang.translate();
    if value > 0.0 {
        t_smol!(tr, "widget.cryptocurrency_etf.net_inflow", name = name)
    } else if value < 0.0 {
        t_smol!(tr, "widget.cryptocurrency_etf.net_outflow", name = name)
    } else {
        t_smol!(tr, "widget.cryptocurrency_etf.net_flow", name = name)
    }
}
