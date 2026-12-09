use ahash::AHashSet;
use app_config::widget::{WidgetConfig, WidgetConfigSchemaVersion};
use market_participants_model::identifier::WalletAddress;
use serde::{Deserialize, Deserializer, Serialize, de};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use widget::services::LanguageState;

pub const MAX_WALLET_ADDRESSES: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum AddressValidationError {
    #[error("wallet address is empty")]
    Empty,
    #[error("invalid Hyperliquid wallet address")]
    Invalid,
    #[error("wallet address is already monitored")]
    Duplicate,
    #[error("monitoring limit reached")]
    LimitReached,
}

impl AddressValidationError {
    pub fn localize(self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Empty | Self::Invalid => lang.text("widget.hyperliquid_wallet.invalid_address"),
            Self::Duplicate => lang.text("widget.hyperliquid_wallet.already_monitored"),
            Self::LimitReached => lang.text("widget.hyperliquid_wallet.limit_reached"),
        }
    }
}

pub fn normalize_wallet_address(raw: &str) -> Result<WalletAddress, AddressValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AddressValidationError::Empty);
    }
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.len() != 40 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AddressValidationError::Invalid);
    }
    let canonical = format_smolstr!("0x{}", hex.to_ascii_lowercase());
    WalletAddress::new(canonical).map_err(|_| AddressValidationError::Invalid)
}

pub fn validate_add_address(
    existing: &[WalletAddress],
    raw: &str,
) -> Result<WalletAddress, AddressValidationError> {
    let address = normalize_wallet_address(raw)?;
    if existing.contains(&address) {
        return Err(AddressValidationError::Duplicate);
    }
    if existing.len() >= MAX_WALLET_ADDRESSES {
        return Err(AddressValidationError::LimitReached);
    }
    Ok(address)
}

pub fn sanitize_addresses(raw: Vec<WalletAddress>) -> (Vec<WalletAddress>, bool) {
    let mut seen: AHashSet<WalletAddress> =
        AHashSet::with_capacity(raw.len().min(MAX_WALLET_ADDRESSES));
    let mut cleaned: Vec<WalletAddress> = Vec::with_capacity(raw.len().min(MAX_WALLET_ADDRESSES));
    let mut changed = false;
    for entry in raw {
        let Ok(normalized) = normalize_wallet_address(entry.as_str()) else {
            changed = true;
            continue;
        };
        if normalized != entry {
            changed = true;
        }
        if cleaned.len() >= MAX_WALLET_ADDRESSES {
            changed = true;
            break;
        }
        if seen.insert(normalized.clone()) {
            cleaned.push(normalized);
        } else {
            changed = true;
        }
    }
    (cleaned, changed)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HyperliquidWalletConfig {
    #[serde(
        default,
        rename = "addresses",
        deserialize_with = "deserialize_addresses"
    )]
    pub addresses: Vec<WalletAddress>,
}

impl WidgetConfig for HyperliquidWalletConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

fn deserialize_addresses<'de, D>(deserializer: D) -> Result<Vec<WalletAddress>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Vec::<SmolStr>::deserialize(deserializer)?;
    if raw.len() > MAX_WALLET_ADDRESSES {
        return Err(de::Error::custom(format!(
            "at most {MAX_WALLET_ADDRESSES} Hyperliquid wallet addresses are supported, got {}",
            raw.len()
        )));
    }
    let mut normalized: Vec<WalletAddress> = Vec::with_capacity(raw.len());
    let mut seen: AHashSet<WalletAddress> = AHashSet::with_capacity(raw.len());
    for entry in raw {
        let address = normalize_wallet_address(entry.as_str()).map_err(de::Error::custom)?;
        if !seen.insert(address.clone()) {
            return Err(de::Error::custom(format!(
                "duplicate Hyperliquid wallet address: {}",
                address.as_str()
            )));
        }
        normalized.push(address);
    }
    Ok(normalized)
}
