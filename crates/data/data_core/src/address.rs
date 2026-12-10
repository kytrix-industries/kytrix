use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use smol_str::SmolStr;
use thiserror::Error;

use crate::error::LocalizedError;

const _: () = assert!(std::mem::size_of::<EvmAddress>() == 20);
const _: () = assert!(std::mem::size_of::<SolanaAddress>() == 32);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum AddressError {
    #[error("invalid ethereum address")]
    InvalidEvmAddress,
    #[error("invalid solana address")]
    InvalidSolanaAddress,
}

impl LocalizedError for AddressError {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::InvalidEvmAddress => "error.address.invalid_evm",
            Self::InvalidSolanaAddress => "error.address.invalid_solana",
        }
    }
}

#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EvmAddress([u8; 20]);

impl EvmAddress {
    pub fn parse(raw: &str) -> Result<Self, AddressError> {
        let Some(hex_str) = raw.strip_prefix("0x") else {
            return Err(AddressError::InvalidEvmAddress);
        };
        if hex_str.len() != 40
            || !hex_str
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(AddressError::InvalidEvmAddress);
        }
        let mut out = [0u8; 20];
        let _ = const_hex::decode_to_slice(hex_str, &mut out);
        Ok(Self(out))
    }

    pub fn parse_case_insensitive(raw: &str) -> Result<Self, AddressError> {
        let trimmed = raw.trim();
        let Some(hex_str) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        else {
            return Err(AddressError::InvalidEvmAddress);
        };
        if hex_str.len() != 40 || !hex_str.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(AddressError::InvalidEvmAddress);
        }
        let mut out = [0u8; 20];
        let _ = const_hex::decode_to_slice(hex_str, &mut out);
        Ok(Self(out))
    }

    pub const fn from_bytes(bytes: [u8; 20]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 20] {
        &self.0
    }

    pub fn to_hex(&self) -> SmolStr {
        let mut buf = [0u8; 42];
        buf[0] = b'0';
        buf[1] = b'x';
        let _ = const_hex::encode_to_slice(self.0, &mut buf[2..]);
        let s = std::str::from_utf8(&buf).unwrap_or("");
        SmolStr::new(s)
    }
}

impl fmt::Debug for EvmAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.to_hex().as_str())
    }
}

impl fmt::Display for EvmAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.to_hex().as_str())
    }
}

impl Serialize for EvmAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.to_hex().as_str())
    }
}

impl<'de> Deserialize<'de> for EvmAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = SmolStr::deserialize(deserializer)?;
        Self::parse(raw.as_str()).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SolanaAddress([u8; 32]);

impl SolanaAddress {
    pub fn parse(raw: &str) -> Result<Self, AddressError> {
        if raw.is_empty() || raw.len() > 44 {
            return Err(AddressError::InvalidSolanaAddress);
        }
        let mut out = [0u8; 32];
        let written = bs58::decode(raw)
            .onto(&mut out)
            .map_err(|_| AddressError::InvalidSolanaAddress)?;
        if written != 32 {
            return Err(AddressError::InvalidSolanaAddress);
        }
        Ok(Self(out))
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_base58(&self) -> SmolStr {
        let mut buf = [0u8; 44];
        let len = bs58::encode(self.0).onto(&mut buf[..]).unwrap_or(0);
        let s = std::str::from_utf8(&buf[..len]).unwrap_or("");
        SmolStr::new(s)
    }
}

impl fmt::Debug for SolanaAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.to_base58().as_str())
    }
}

impl fmt::Display for SolanaAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.to_base58().as_str())
    }
}

impl Serialize for SolanaAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.to_base58().as_str())
    }
}

impl<'de> Deserialize<'de> for SolanaAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = SmolStr::deserialize(deserializer)?;
        Self::parse(raw.as_str()).map_err(serde::de::Error::custom)
    }
}
