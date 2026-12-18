use rust_decimal::RoundingStrategy;
use smol_str::SmolStr;

pub type Decimal = rust_decimal::Decimal;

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
    let current_places = rounded.scale() as usize;
    let target_places = places as usize;
    let mut out = rounded.to_string();
    if current_places < target_places {
        if current_places == 0 {
            out.push('.');
        }
        out.extend(std::iter::repeat_n('0', target_places - current_places));
    }
    SmolStr::new(out)
}
