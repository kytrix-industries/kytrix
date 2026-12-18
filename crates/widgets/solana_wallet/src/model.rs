use ahash::AHashSet;
use data_core::{address::SolanaAddress, error::LocalizedError as _, stream::StreamCloseReason};
use kytrix_model::{
    domains::{WalletSelection, WalletSelectionsPage, WalletTransfer, compare_wallet_selections},
    error::{KytrixError, MutationUnknown},
    session::SessionEntitlements,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use ui::{controls::feedback::AlertTone, kit::icon::IconName};
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

pub const MAX_TRANSFERS: usize = 50;
pub const SOLSCAN_TX_BASE_URL: &str = "https://solscan.io/tx/";
pub const SOLSCAN_ACCOUNT_BASE_URL: &str = "https://solscan.io/account/";

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum SolanaAddressValidationError {
    #[error("the Solana wallet address is empty")]
    Empty,
    #[error("the Solana wallet address is not valid canonical Base58")]
    InvalidBase58,
}

impl SolanaAddressValidationError {
    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Empty | Self::InvalidBase58 => lang.text("widget.solana_wallet.invalid_address"),
        }
    }
}

pub fn validate_solana_address(raw: &str) -> Result<SmolStr, SolanaAddressValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SolanaAddressValidationError::Empty);
    }
    let parsed =
        SolanaAddress::parse(trimmed).map_err(|_| SolanaAddressValidationError::InvalidBase58)?;
    let canonical = parsed.to_base58();
    if canonical.as_str() != trimmed {
        return Err(SolanaAddressValidationError::InvalidBase58);
    }
    Ok(canonical)
}

pub fn solscan_tx_url(event_id: &str) -> SmolStr {
    format_smolstr!("{SOLSCAN_TX_BASE_URL}{event_id}")
}

pub fn solscan_account_url(address: &str) -> SmolStr {
    format_smolstr!("{SOLSCAN_ACCOUNT_BASE_URL}{address}")
}

pub fn format_transfer_time(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--"),
            |dt| {
                format_smolstr!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    dt.year(),
                    u8::from(dt.month()),
                    dt.day(),
                    dt.hour(),
                    dt.minute(),
                    dt.second()
                )
            },
        )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferDirection {
    Incoming,
    Outgoing,
    SelfTransfer,
    Observed,
}

impl TransferDirection {
    pub fn resolve(from: &str, to: &str, monitored: &AHashSet<SmolStr>) -> Self {
        let from_monitored = monitored.contains(from);
        let to_monitored = monitored.contains(to);
        match (from_monitored, to_monitored) {
            (true, true) => Self::SelfTransfer,
            (false, true) => Self::Incoming,
            (true, false) => Self::Outgoing,
            (false, false) => Self::Observed,
        }
    }

    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Incoming => "IN",
            Self::Outgoing => "OUT",
            Self::SelfTransfer => "SELF",
            Self::Observed => "TX",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TransferFeed {
    items: Vec<WalletTransfer>,
}

impl TransferFeed {
    pub fn with_capacity() -> Self {
        Self {
            items: Vec::with_capacity(MAX_TRANSFERS),
        }
    }

    pub fn from_items(items: Vec<WalletTransfer>) -> Self {
        let mut feed = Self::with_capacity();
        for item in items {
            let _ = feed.push(item);
        }
        feed
    }

    pub fn push(&mut self, transfer: WalletTransfer) -> bool {
        if self
            .items
            .iter()
            .any(|current| current.event_id == transfer.event_id)
        {
            return false;
        }
        let insertion = self.items.iter().position(|current| {
            current.timestamp < transfer.timestamp
                || (current.timestamp == transfer.timestamp
                    && current.event_id.as_str() < transfer.event_id.as_str())
        });
        if self.items.len() >= MAX_TRANSFERS && insertion.is_none() {
            return false;
        }
        if self.items.len() >= MAX_TRANSFERS {
            self.items.pop();
        }
        match insertion {
            Some(index) => self.items.insert(index, transfer),
            None => self.items.push(transfer),
        }
        true
    }

    pub fn items(&self) -> &[WalletTransfer] {
        &self.items
    }

    pub const fn len(&self) -> usize {
        self.items.len()
    }

    pub const fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionQuota {
    pub revision: u64,
    pub limit: usize,
}

pub fn extract_solana_wallet_limit(state: &SessionEntitlements) -> usize {
    state.limit_for("solana_wallet_monitoring").unwrap_or(0) as usize
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum SolanaWalletDataError {
    #[error("the confirmed Solana wallet address does not fit the monitored address list")]
    InconsistentSelections,
}

impl SolanaWalletDataError {
    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::InconsistentSelections => {
                lang.text("widget.solana_wallet.inconsistent_selections")
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionData {
    pub selections: Vec<WalletSelection>,
    pub limit: usize,
}

impl SelectionData {
    pub fn from_page(page: WalletSelectionsPage) -> Self {
        Self {
            selections: page.selections,
            limit: page.limit,
        }
    }

    pub fn contains(&self, address: &str) -> bool {
        self.selections
            .iter()
            .any(|current| current.address.as_str() == address)
    }

    pub fn address_set(&self) -> AHashSet<SmolStr> {
        let mut set = AHashSet::with_capacity(self.selections.len());
        for selection in &self.selections {
            set.insert(selection.address.clone());
        }
        set
    }

    pub fn with_added(
        &self,
        requested: &str,
        selection: WalletSelection,
        effective_limit: usize,
    ) -> Result<Self, SolanaWalletDataError> {
        if selection.address.as_str() != requested
            || self.selections.len() >= effective_limit
            || self.contains(selection.address.as_str())
        {
            return Err(SolanaWalletDataError::InconsistentSelections);
        }
        let mut selections = Vec::with_capacity(self.selections.len() + 1);
        selections.extend(self.selections.iter().cloned());
        selections.push(selection);
        selections.sort_by(compare_wallet_selections);
        Ok(Self {
            selections,
            limit: self.limit,
        })
    }

    pub fn with_deleted(&self, address: &str) -> Self {
        let selections = self
            .selections
            .iter()
            .filter(|current| current.address.as_str() != address)
            .cloned()
            .collect();
        Self {
            selections,
            limit: self.limit,
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum SolanaWalletError {
    #[error("the current account is not entitled to Solana wallet monitoring")]
    EntitlementRequired,
    #[error("the Solana wallet service is unavailable")]
    Unavailable,
    #[error("the Solana wallet service request failed: {0}")]
    Service(KytrixError),
    #[error("the Solana wallet stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
}

impl SolanaWalletError {
    pub fn from_service(error: KytrixError) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }

    pub fn from_stream_closed(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(self, Self::EntitlementRequired)
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Service(service) => service.i18n_key(),
            Self::StreamClosed(reason) => reason.i18n_key(),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::EntitlementRequired => lang.text("error.kytrix.server_entitlement_required"),
            Self::Unavailable => lang.text("error.kytrix.closed"),
            Self::Service(service) => lang.text(service.i18n_key()),
            Self::StreamClosed(reason) => lang.text(reason.i18n_key()),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SelectionFeedback {
    Added,
    Validation(SolanaAddressValidationError),
    Duplicate,
    QuotaFull,
    Rejected(KytrixError),
    Unknown(MutationUnknown),
    Inconsistent(SolanaWalletDataError),
    Service(SolanaWalletError),
}

impl SelectionFeedback {
    pub const fn tone(&self) -> AlertTone {
        match self {
            Self::Added => AlertTone::Success,
            Self::Duplicate | Self::QuotaFull | Self::Unknown(_) => AlertTone::Warning,
            Self::Validation(_) | Self::Rejected(_) | Self::Inconsistent(_) | Self::Service(_) => {
                AlertTone::Danger
            }
        }
    }

    pub const fn is_validation_error(&self) -> bool {
        matches!(self, Self::Validation(_))
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Added => lang.text("widget.solana_wallet.add_success"),
            Self::Validation(err) => err.localized_message(lang),
            Self::Duplicate | Self::QuotaFull => lang.text("widget.solana_wallet.conflict"),
            Self::Rejected(err) => lang.text(err.i18n_key()),
            Self::Unknown(unknown) => lang.text(unknown.i18n_key()),
            Self::Inconsistent(err) => err.localized_message(lang),
            Self::Service(err) => err.localized_message(lang),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SolanaWalletWarm {
    pub account_id: SmolStr,
    pub selections: Option<SelectionData>,
    pub session_quota: Option<SessionQuota>,
    pub transfers: Vec<WalletTransfer>,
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

pub fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    let clean = strip_paragraph_markup(lang.text("widget.solana_wallet.logged_out").as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}

pub fn empty_addresses_notice(lang: &LanguageState) -> NoticeSpec {
    let clean = strip_paragraph_markup(lang.text("widget.solana_wallet.empty_addresses").as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Wallet))
}
