use std::{collections::VecDeque, sync::Arc};

use ahash::AHashSet;
use data_core::{address::EvmAddress, error::LocalizedError as _, stream::StreamCloseReason};
use kytrix_model::{
    domains::{WalletSelection, WalletTransfer, compare_wallet_selections},
    error::{KytrixError, MutationUnknown},
    session::SessionEntitlements,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use ui::kit::icon::IconName;
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

pub const MAX_TRANSFERS: usize = 50;

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum AddressValidationError {
    #[error("the Ethereum wallet address is empty")]
    Empty,
    #[error("the Ethereum wallet address is invalid")]
    InvalidFormat,
}

impl AddressValidationError {
    pub fn localized_message(self, lang: &LanguageState) -> SmolStr {
        let _ = self;
        lang.text("widget.ethereum_wallet.invalid_address")
    }
}

pub fn canonicalize_ethereum_address(input: &str) -> Result<SmolStr, AddressValidationError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(AddressValidationError::Empty);
    }
    if !trimmed.starts_with("0x") {
        return Err(AddressValidationError::InvalidFormat);
    }
    let address = EvmAddress::parse_case_insensitive(trimmed)
        .map_err(|_| AddressValidationError::InvalidFormat)?;
    Ok(address.to_hex())
}

pub fn extract_session_limit(state: &SessionEntitlements) -> u32 {
    state.features.ethereum_wallet
}

pub fn explorer_url_for_address(address: &str) -> SmolStr {
    format_smolstr!("https://etherscan.io/address/{address}")
}

pub fn explorer_url_for_tx(tx_hash: &str) -> SmolStr {
    format_smolstr!("https://etherscan.io/tx/{tx_hash}")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferDirection {
    Incoming,
    Outgoing,
    Internal,
    Transfer,
}

impl TransferDirection {
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Incoming => "IN",
            Self::Outgoing => "OUT",
            Self::Internal => "SELF",
            Self::Transfer => "TX",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferItem {
    pub event_id: SmolStr,
    pub tx_hash: SmolStr,
    pub timestamp: i64,
    pub from_address: Option<SmolStr>,
    pub to_address: Option<SmolStr>,
    pub amount: SmolStr,
    pub token_symbol: SmolStr,
}

impl TransferItem {
    pub fn from_transfer(transfer: WalletTransfer) -> Self {
        Self {
            event_id: transfer.event_id,
            tx_hash: transfer.tx_hash,
            timestamp: transfer.timestamp_ms.as_i64(),
            from_address: transfer.from_address,
            to_address: transfer.to_address,
            amount: transfer.amount,
            token_symbol: transfer.token_symbol,
        }
    }

    pub fn formatted_amount(&self) -> SmolStr {
        format_smolstr!("{} {}", self.amount, self.token_symbol)
    }

    pub fn formatted_time(&self, zone: UtcOffset) -> SmolStr {
        format_time(self.timestamp, zone)
    }

    pub fn is_from_monitored(&self, monitored: &AHashSet<SmolStr>) -> bool {
        self.from_address
            .as_ref()
            .is_some_and(|addr| monitored.contains(addr))
    }

    pub fn is_to_monitored(&self, monitored: &AHashSet<SmolStr>) -> bool {
        self.to_address
            .as_ref()
            .is_some_and(|addr| monitored.contains(addr))
    }

    pub fn direction(&self, monitored: &AHashSet<SmolStr>) -> TransferDirection {
        let from_watched = self.is_from_monitored(monitored);
        let to_watched = self.is_to_monitored(monitored);
        match (from_watched, to_watched) {
            (false, true) => TransferDirection::Incoming,
            (true, false) => TransferDirection::Outgoing,
            (true, true) => TransferDirection::Internal,
            (false, false) => TransferDirection::Transfer,
        }
    }

    pub fn primary_address(&self, monitored: &AHashSet<SmolStr>) -> Option<&SmolStr> {
        if let Some(from) = self.from_address.as_ref()
            && monitored.contains(from)
        {
            return Some(from);
        }
        if let Some(to) = self.to_address.as_ref()
            && monitored.contains(to)
        {
            return Some(to);
        }
        self.from_address.as_ref().or(self.to_address.as_ref())
    }

    pub fn explorer_url(&self, monitored: &AHashSet<SmolStr>) -> SmolStr {
        if !self.tx_hash.is_empty() {
            explorer_url_for_tx(&self.tx_hash)
        } else if let Some(addr) = self.primary_address(monitored) {
            explorer_url_for_address(addr)
        } else {
            SmolStr::new_static("https://etherscan.io")
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TransferFeed {
    items: VecDeque<Arc<TransferItem>>,
}

impl TransferFeed {
    pub fn new() -> Self {
        Self {
            items: VecDeque::with_capacity(MAX_TRANSFERS),
        }
    }

    pub fn from_items(items: Vec<Arc<TransferItem>>) -> Self {
        let mut feed = Self::new();
        for item in items.into_iter().take(MAX_TRANSFERS) {
            feed.push_item(item);
        }
        feed
    }

    pub fn push(&mut self, transfer: WalletTransfer) -> Option<usize> {
        self.push_item(Arc::new(TransferItem::from_transfer(transfer)))
    }

    pub fn push_item(&mut self, item: Arc<TransferItem>) -> Option<usize> {
        if self
            .items
            .iter()
            .any(|current| current.event_id == item.event_id)
        {
            return None;
        }
        let insertion = self.items.iter().position(|current| {
            current.timestamp < item.timestamp
                || (current.timestamp == item.timestamp
                    && current.event_id.as_str() < item.event_id.as_str())
        });
        if self.items.len() == MAX_TRANSFERS && insertion.is_none() {
            return None;
        }
        if self.items.len() == MAX_TRANSFERS {
            self.items.pop_back();
        }
        let index = match insertion {
            Some(index) => {
                self.items.insert(index, item);
                index
            }
            None => {
                let index = self.items.len();
                self.items.push_back(item);
                index
            }
        };
        Some(index)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&Arc<TransferItem>> {
        self.items.get(index)
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn to_vec(&self) -> Vec<Arc<TransferItem>> {
        self.items.iter().cloned().collect()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionData {
    selections: Arc<[WalletSelection]>,
}

impl SelectionData {
    pub fn from_vec(mut selections: Vec<WalletSelection>) -> Self {
        selections.sort_by(compare_wallet_selections);
        Self {
            selections: selections.into(),
        }
    }

    pub fn selections(&self) -> &[WalletSelection] {
        &self.selections
    }

    pub fn len(&self) -> usize {
        self.selections.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selections.is_empty()
    }

    pub fn contains(&self, address: &str) -> bool {
        self.selections
            .iter()
            .any(|selection| selection.address == address)
    }

    pub fn address_set(&self) -> AHashSet<SmolStr> {
        let mut set = AHashSet::with_capacity(self.selections.len());
        for selection in self.selections.iter() {
            set.insert(selection.address.clone());
        }
        set
    }
}

#[derive(Clone, Debug)]
pub struct EthereumWalletWarm {
    pub account_id: SmolStr,
    pub selections: Option<SelectionData>,
    pub session_limit: Option<u32>,
    pub transfers: Vec<Arc<TransferItem>>,
    pub scroll_y: f32,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum EthereumWalletError {
    #[error("the current account is not entitled to Ethereum wallet monitoring")]
    EntitlementRequired,
    #[error("the Ethereum wallet stream is unavailable")]
    Unavailable,
    #[error("the Ethereum wallet service failed: {0}")]
    Service(KytrixError),
    #[error("the Ethereum wallet stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
}

impl EthereumWalletError {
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
            Self::Unavailable => lang.text("widget.ethereum_wallet.stream_unavailable"),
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
pub enum DialogError {
    InvalidAddress,
    Duplicate,
    QuotaFull { current: usize, limit: usize },
    Service(KytrixError),
    Unknown(MutationUnknown),
    StreamUnavailable,
}

impl DialogError {
    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::InvalidAddress => lang.text("widget.ethereum_wallet.invalid_address"),
            Self::Duplicate | Self::QuotaFull { .. } => {
                lang.text("widget.ethereum_wallet.conflict")
            }
            Self::Service(error) => lang.text(error.i18n_key()),
            Self::Unknown(error) => lang.text(error.i18n_key()),
            Self::StreamUnavailable => lang.text("widget.ethereum_wallet.stream_unavailable"),
        }
    }

    pub fn detail(&self) -> Option<SmolStr> {
        match self {
            Self::QuotaFull { current, limit } => Some(format_smolstr!("{current}/{limit}")),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DialogNotice {
    Added,
    Error(DialogError),
}

pub fn format_time(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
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
    let raw = lang.text("widget.ethereum_wallet.logged_out");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}

pub fn empty_addresses_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.ethereum_wallet.empty_addresses");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Wallet))
}
