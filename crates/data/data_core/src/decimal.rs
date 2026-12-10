use std::fmt::{self, Write};

pub use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use smol_str::SmolStr;

pub fn parse_decimal(raw: &str) -> Option<Decimal> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.as_bytes().iter().any(|&b| b == b'e' || b == b'E') {
        Decimal::from_scientific(trimmed).ok()
    } else {
        Decimal::from_str_exact(trimmed).ok()
    }
}

pub fn parse_non_negative_decimal(raw: &str) -> Option<Decimal> {
    let value = parse_decimal(raw)?;
    (!value.is_sign_negative()).then_some(value)
}

pub fn parse_positive_decimal(raw: &str) -> Option<Decimal> {
    let value = parse_decimal(raw)?;
    (value > Decimal::ZERO).then_some(value)
}

pub fn decimal_floor_to_tick(value: Decimal, tick: Decimal) -> Option<Decimal> {
    if tick <= Decimal::ZERO {
        return None;
    }
    let ratio = value.checked_div(tick)?;
    ratio.floor().checked_mul(tick)
}

pub fn decimal_ceil_to_tick(value: Decimal, tick: Decimal) -> Option<Decimal> {
    if tick <= Decimal::ZERO {
        return None;
    }
    let ratio = value.checked_div(tick)?;
    ratio.ceil().checked_mul(tick)
}

pub fn format_decimal_places(value: Decimal, places: u32) -> SmolStr {
    let rounded = value.round_dp_with_strategy(places, RoundingStrategy::MidpointAwayFromZero);
    let mut out = StackBuf::new();
    let _ = write!(&mut out, "{:.prec$}", rounded, prec = places as usize);
    SmolStr::new(out.as_str())
}

struct StackBuf {
    bytes: [u8; 64],
    len: usize,
}

impl StackBuf {
    const fn new() -> Self {
        Self {
            bytes: [0u8; 64],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl fmt::Write for StackBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let src = s.as_bytes();
        let avail = self.bytes.len().saturating_sub(self.len);
        let take = src.len().min(avail);
        self.bytes[self.len..self.len + take].copy_from_slice(&src[..take]);
        self.len += take;
        Ok(())
    }
}
