use std::collections::BTreeMap;

use data_core::time::UnixMillis;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum PlanCode {
    #[default]
    #[serde(rename = "free")]
    Free,
    #[serde(rename = "plus")]
    Plus,
    #[serde(rename = "pro")]
    Pro,
}

impl PlanCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Plus => "plus",
            Self::Pro => "pro",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum WalletKind {
    #[serde(rename = "ethereum")]
    Ethereum,
    #[serde(rename = "solana")]
    Solana,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AccountIdentity {
    pub user_id: SmolStr,
    pub wallet_kind: WalletKind,
    pub wallet_address: SmolStr,
    pub plan: PlanCode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntitlementValue {
    Enabled(bool),
    Limit(u32),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntitlementFeature {
    pub key: SmolStr,
    pub display_name_en: SmolStr,
    pub display_name_zh: SmolStr,
    pub description: SmolStr,
    pub unit: SmolStr,
    pub min_value: u32,
    pub max_value: u32,
    pub sort_order: u32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionEntitlements {
    pub revision: u64,
    pub plan: PlanCode,
    pub values: BTreeMap<SmolStr, EntitlementValue>,
    pub catalog: Vec<EntitlementFeature>,
    pub next_change_at: Option<UnixMillis>,
}

impl SessionEntitlements {
    pub fn limit_for(&self, key: &str) -> Option<u32> {
        match self.values.get(key)? {
            EntitlementValue::Limit(limit) => Some(*limit),
            EntitlementValue::Enabled(_) => Some(0),
        }
    }

    pub fn x_account_limit(&self) -> Option<u32> {
        match self.values.get("x") {
            Some(EntitlementValue::Limit(limit)) => Some(*limit),
            Some(EntitlementValue::Enabled(false)) => Some(0),
            Some(EntitlementValue::Enabled(true)) | None => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthSessionState {
    SignedOut,
    SignedIn(AccountIdentity),
    RefreshOutcomeUnknown,
    Invalidated,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoginFlowStarted {
    pub authorize_url: SmolStr,
}
