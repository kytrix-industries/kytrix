use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct UnixMillis(i64);

impl UnixMillis {
    pub const ZERO: Self = Self(0);

    pub fn now() -> Self {
        let dur = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after unix epoch");
        Self(dur.as_millis() as i64)
    }

    pub const fn new(ms: i64) -> Option<Self> {
        if ms >= 0 { Some(Self(ms)) } else { None }
    }

    pub const fn from_secs(secs: i64) -> Option<Self> {
        if secs < 0 {
            return None;
        }
        match secs.checked_mul(1000) {
            Some(ms) => Some(Self(ms)),
            None => None,
        }
    }

    pub const fn as_i64(self) -> i64 {
        self.0
    }

    pub const fn as_secs(self) -> i64 {
        self.0 / 1000
    }

    pub const fn checked_add_ms(self, delta: i64) -> Option<Self> {
        match self.0.checked_add(delta) {
            Some(ms) if ms >= 0 => Some(Self(ms)),
            _ => None,
        }
    }

    pub const fn checked_sub_ms(self, delta: i64) -> Option<Self> {
        match self.0.checked_sub(delta) {
            Some(ms) if ms >= 0 => Some(Self(ms)),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for UnixMillis {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = i64::deserialize(deserializer)?;
        Self::new(raw).ok_or_else(|| serde::de::Error::custom("timestamp must be non-negative"))
    }
}
