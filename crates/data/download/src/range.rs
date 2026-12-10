use http::{
    HeaderMap,
    header::{ETAG, HeaderName, LAST_MODIFIED},
};
use smol_str::SmolStr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContentRange {
    pub start: u64,
    pub end: u64,
    pub total: Option<u64>,
}

pub fn parse_content_range(header: &str) -> Option<ContentRange> {
    let (unit, rest) = header.trim().split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range_part, total_part) = rest.trim().split_once('/')?;
    let (start_str, end_str) = range_part.split_once('-')?;
    let start = parse_digits_u64(start_str)?;
    let end = parse_digits_u64(end_str)?;
    if end < start || end == u64::MAX {
        return None;
    }
    let total = if total_part == "*" {
        None
    } else {
        let total = parse_digits_u64(total_part)?;
        if total <= end {
            return None;
        }
        Some(total)
    };
    Some(ContentRange { start, end, total })
}

pub fn extract_validator(headers: &HeaderMap) -> Option<SmolStr> {
    if let Some(etag) = header_str(headers, ETAG)
        && !etag.starts_with("W/")
        && !etag.starts_with("w/")
    {
        return Some(SmolStr::new(etag));
    }
    header_str(headers, LAST_MODIFIED).map(SmolStr::new)
}

fn parse_digits_u64(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn header_str(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}
