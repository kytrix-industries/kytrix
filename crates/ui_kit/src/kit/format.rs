use smol_str::{SmolStr, format_smolstr};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumericParts {
    pub main: SmolStr,
    pub trailing_zeros: SmolStr,
}

pub fn format_price(value: f64, decimals: usize) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let abs = value.abs();
    let raw = format!("{abs:.decimals$}");
    let (int_part, frac_part) = match raw.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (raw.as_str(), None),
    };
    let grouped = group_thousands(int_part);
    match frac_part {
        Some(f) => format_smolstr!("{sign}{grouped}.{f}"),
        None => format_smolstr!("{sign}{grouped}"),
    }
}

pub fn format_signed_delta(value: f64, decimals: usize) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    let sign = if value > 0.0 {
        "+"
    } else if value < 0.0 {
        "-"
    } else {
        ""
    };
    let abs = value.abs();
    let formatted = format_price(abs, decimals);
    format_smolstr!("{sign}{formatted}")
}

pub fn format_percent(value: f64, decimals: usize, signed: bool) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    if signed {
        let sign = if value > 0.0 {
            "+"
        } else if value < 0.0 {
            "-"
        } else {
            ""
        };
        let abs = value.abs();
        format_smolstr!("{sign}{abs:.decimals$}%")
    } else {
        format_smolstr!("{value:.decimals$}%")
    }
}

pub fn format_compact_volume(value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let abs = value.abs();
    if abs >= 1_000_000_000_000.0 {
        format_smolstr!("{sign}{:.2}T", abs / 1_000_000_000_000.0)
    } else if abs >= 1_000_000_000.0 {
        format_smolstr!("{sign}{:.2}B", abs / 1_000_000_000.0)
    } else if abs >= 1_000_000.0 {
        format_smolstr!("{sign}{:.2}M", abs / 1_000_000.0)
    } else if abs >= 1_000.0 {
        format_smolstr!("{sign}{:.2}K", abs / 1_000.0)
    } else {
        format_smolstr!("{sign}{abs:.2}")
    }
}

pub fn format_funding_rate(rate_percent: f64) -> SmolStr {
    if !rate_percent.is_finite() {
        return SmolStr::new_static("--");
    }
    let sign = if rate_percent > 0.0 {
        "+"
    } else if rate_percent < 0.0 {
        "-"
    } else {
        ""
    };
    let abs = rate_percent.abs();
    format_smolstr!("{sign}{abs:.4}%")
}

pub fn split_trailing_zeros(formatted: &str) -> NumericParts {
    let Some((int_part, frac_part)) = formatted.split_once('.') else {
        return NumericParts {
            main: SmolStr::new(formatted),
            trailing_zeros: SmolStr::new_static(""),
        };
    };
    let trimmed = frac_part.trim_end_matches('0');
    let zero_count = frac_part.len() - trimmed.len();
    if zero_count == 0 {
        return NumericParts {
            main: SmolStr::new(formatted),
            trailing_zeros: SmolStr::new_static(""),
        };
    }
    if trimmed.is_empty() {
        return NumericParts {
            main: format_smolstr!("{int_part}."),
            trailing_zeros: SmolStr::new(frac_part),
        };
    }
    NumericParts {
        main: format_smolstr!("{int_part}.{trimmed}"),
        trailing_zeros: SmolStr::new(&frac_part[trimmed.len()..]),
    }
}

pub fn format_quantity_split(value: f64, decimals: usize) -> NumericParts {
    let full = format_price(value, decimals);
    split_trailing_zeros(full.as_str())
}

fn group_thousands(digits: &str) -> String {
    let len = digits.len();
    if len <= 3 {
        return digits.to_owned();
    }
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
