use std::{
    borrow::Borrow,
    fmt,
    sync::atomic::{AtomicU64, Ordering},
};

pub use app_config::workspace::{FollowGroup, PaneId, TabId, WorkspaceId};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use smol_str::SmolStr;
use thiserror::Error;

const MAX_WIDGET_ID_LEN: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct WidgetId(SmolStr);

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum InvalidWidgetId {
    #[error("widget id must not be empty")]
    Empty,
    #[error("widget id exceeds maximum length of {MAX_WIDGET_ID_LEN} bytes")]
    TooLong,
    #[error("widget id contains invalid characters or segment structure")]
    InvalidSyntax,
}

impl WidgetId {
    pub const fn new_static(value: &'static str) -> Self {
        assert!(validate_bytes(value.as_bytes()));
        Self(SmolStr::new_static(value))
    }

    pub fn parse(value: impl Into<SmolStr>) -> Result<Self, InvalidWidgetId> {
        let raw = value.into();
        if raw.is_empty() {
            return Err(InvalidWidgetId::Empty);
        }
        if raw.len() > MAX_WIDGET_ID_LEN {
            return Err(InvalidWidgetId::TooLong);
        }
        if !validate_bytes(raw.as_bytes()) {
            return Err(InvalidWidgetId::InvalidSyntax);
        }
        Ok(Self(raw))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

const fn validate_bytes(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > MAX_WIDGET_ID_LEN {
        return false;
    }
    let mut i = 0;
    let mut seg_len = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'.' {
            if seg_len == 0 {
                return false;
            }
            seg_len = 0;
        } else if b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-' {
            if seg_len == 0 && !b.is_ascii_lowercase() {
                return false;
            }
            seg_len += 1;
        } else {
            return false;
        }
        i += 1;
    }
    seg_len > 0
}

impl Borrow<str> for WidgetId {
    fn borrow(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for WidgetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str())
    }
}

impl<'de> Deserialize<'de> for WidgetId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = SmolStr::deserialize(deserializer)?;
        Self::parse(raw).map_err(D::Error::custom)
    }
}

static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_SPLIT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WidgetInstanceId(u64);

impl WidgetInstanceId {
    pub fn next() -> Self {
        Self(NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed))
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SplitId(u64);

impl SplitId {
    pub fn next() -> Self {
        Self(NEXT_SPLIT_ID.fetch_add(1, Ordering::Relaxed))
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}
