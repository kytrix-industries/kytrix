use smol_str::SmolStr;

const POW10_F64: [f64; 13] = [
    1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12,
];
const POW10_U64: [u64; 13] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
    10_000_000_000,
    100_000_000_000,
    1_000_000_000_000,
];

fn format_scaled_stack(
    scaled: u64,
    decimals: usize,
    sign: Option<u8>,
    group: bool,
    suffix: Option<u8>,
) -> SmolStr {
    let mut buf = [0u8; 40];
    let mut pos = buf.len();
    if let Some(s) = suffix {
        pos -= 1;
        buf[pos] = s;
    }
    let scale = POW10_U64[decimals];
    let mut int_part = scaled / scale;
    if decimals > 0 {
        let mut frac = scaled % scale;
        for _ in 0..decimals {
            pos -= 1;
            buf[pos] = b'0' + (frac % 10) as u8;
            frac /= 10;
        }
        pos -= 1;
        buf[pos] = b'.';
    }
    let mut digits = 0usize;
    loop {
        if group && digits > 0 && digits.is_multiple_of(3) {
            pos -= 1;
            buf[pos] = b',';
        }
        pos -= 1;
        buf[pos] = b'0' + (int_part % 10) as u8;
        int_part /= 10;
        digits += 1;
        if int_part == 0 {
            break;
        }
    }
    if scaled > 0
        && let Some(s) = sign
    {
        pos -= 1;
        buf[pos] = s;
    }
    SmolStr::new(std::str::from_utf8(&buf[pos..]).expect("ascii numeric"))
}

fn format_number(
    value: f64,
    decimals: usize,
    signed: bool,
    group: bool,
    suffix: Option<u8>,
) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    let d = decimals.min(12);
    let abs = value.abs();
    let sign = if value < 0.0 {
        Some(b'-')
    } else if signed && value > 0.0 {
        Some(b'+')
    } else {
        None
    };
    let scaled_f = (abs * POW10_F64[d]).round();
    if scaled_f < (u64::MAX as f64) * 0.5 {
        return format_scaled_stack(scaled_f as u64, d, sign, group, suffix);
    }
    let raw = format!("{abs:.d$}");
    let (ip, fp) = raw.split_once('.').unwrap_or((raw.as_str(), ""));
    let mut out = String::with_capacity(raw.len() + raw.len() / 3 + 2);
    out.extend(sign.map(char::from));
    for (i, ch) in ip.bytes().enumerate() {
        if group && i > 0 && (ip.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch as char);
    }
    if d > 0 {
        out.extend(['.'].into_iter().chain(fp.chars()));
    }
    out.extend(suffix.map(char::from));
    SmolStr::new(&out)
}

pub fn format_price(value: f64, decimals: usize) -> SmolStr {
    format_number(value, decimals, false, true, None)
}
pub fn format_signed_delta(value: f64, decimals: usize) -> SmolStr {
    format_number(value, decimals, true, true, None)
}
pub fn format_percent(value: f64, decimals: usize, signed: bool) -> SmolStr {
    format_number(value, decimals, signed, false, Some(b'%'))
}

pub fn format_compact_volume(value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    const TIERS: [(f64, Option<u8>); 5] = [
        (1.0, None),
        (1e3, Some(b'K')),
        (1e6, Some(b'M')),
        (1e9, Some(b'B')),
        (1e12, Some(b'T')),
    ];
    let abs = value.abs();
    let mut tier = 0usize;
    while tier + 1 < TIERS.len() && abs >= TIERS[tier + 1].0 {
        tier += 1;
    }
    let mut val = abs / TIERS[tier].0;
    if tier + 1 < TIERS.len() && (val * 100.0).round() >= 100_000.0 {
        tier += 1;
        val = abs / TIERS[tier].0;
    }
    format_number(
        if value < 0.0 { -val } else { val },
        2,
        false,
        false,
        TIERS[tier].1,
    )
}
