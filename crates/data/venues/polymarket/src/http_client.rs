use bytes::Bytes;
use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use http::{HeaderMap, HeaderValue, Method, StatusCode, header::CONTENT_TYPE};
use market_model::error::MarketError;
use market_runtime::adapter::VenueContext;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use smol_str::{SmolStr, format_smolstr};
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
    proxy::router::RouteKey,
};
use url::Url;

pub(crate) const POLYMARKET_ROUTE_KEY: RouteKey = RouteKey::new_static("venue:polymarket");

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum WireNumber {
    Str(SmolStr),
    Num(f64),
}

impl WireNumber {
    pub(crate) fn to_decimal(&self) -> Option<Decimal> {
        match self {
            Self::Str(raw) => parse_decimal(raw),
            Self::Num(val) => f64_to_decimal(*val),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum WireTimestamp {
    Str(SmolStr),
    Int(i64),
}

impl WireTimestamp {
    pub(crate) fn to_unix_millis(&self) -> Option<UnixMillis> {
        let raw = match self {
            Self::Str(s) => s.trim().parse::<i64>().ok()?,
            Self::Int(n) => *n,
        };
        UnixMillis::new(raw)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum WireId {
    Str(SmolStr),
    Int(u64),
}

impl WireId {
    pub(crate) fn to_smol_str(&self) -> SmolStr {
        match self {
            Self::Str(s) => s.clone(),
            Self::Int(n) => format_smolstr!("{n}"),
        }
    }
}

pub(crate) fn f64_to_decimal(value: f64) -> Option<Decimal> {
    if !value.is_finite() {
        return None;
    }
    parse_decimal(&format_smolstr!("{value}"))
}

pub(crate) fn parse_iso_timestamp(raw: &str) -> Option<UnixMillis> {
    let trimmed = raw.trim();
    let ts = trimmed
        .parse::<jiff::Timestamp>()
        .or_else(|_| format_smolstr!("{trimmed}T00:00:00Z").parse::<jiff::Timestamp>())
        .ok()?;
    UnixMillis::new(ts.as_millisecond())
}

pub(crate) fn parse_base_url(base: &str) -> Result<Url, MarketError> {
    let mut url = Url::parse(base).map_err(|_| MarketError::InvalidRequest {
        reason: SmolStr::new_static("invalid polymarket endpoint url"),
    })?;
    if url.path_segments_mut().is_err() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("polymarket endpoint url cannot be a base"),
        });
    }
    Ok(url)
}

pub(crate) fn extend_url(base: &Url, segments: &[&str], query: &[(&str, &str)]) -> Url {
    let mut url = base.clone();
    {
        let mut path = url
            .path_segments_mut()
            .expect("validated polymarket base url supports path segments");
        path.pop_if_empty();
        for segment in segments {
            path.push(segment);
        }
    }
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in query {
            pairs.append_pair(key, value);
        }
    }
    url
}

pub(crate) fn build_url(
    base: &str,
    segments: &[&str],
    query: &[(&str, &str)],
) -> Result<Url, MarketError> {
    let base_url = parse_base_url(base)?;
    Ok(extend_url(&base_url, segments, query))
}

pub(crate) fn map_transport_error(err: TransportError) -> MarketError {
    if err.is_cancelled() {
        MarketError::Cancelled
    } else if err.is_timeout() {
        MarketError::Timeout
    } else {
        MarketError::Network {
            reason: SmolStr::new(err.to_string()),
            retryable: true,
        }
    }
}

pub(crate) fn map_http_status(status: StatusCode, is_order_book: bool) -> MarketError {
    match status {
        StatusCode::TOO_MANY_REQUESTS => MarketError::RateLimited,
        StatusCode::NOT_FOUND if is_order_book => MarketError::NoOrderBook,
        StatusCode::NOT_FOUND => MarketError::InvalidRequest {
            reason: SmolStr::new_static("polymarket resource not found"),
        },
        StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => MarketError::Timeout,
        s if s.is_server_error() => MarketError::Network {
            reason: format_smolstr!("polymarket server error (http {})", s.as_u16()),
            retryable: true,
        },
        s if s.is_client_error() => MarketError::InvalidRequest {
            reason: format_smolstr!("polymarket request rejected (http {})", s.as_u16()),
        },
        s => MarketError::Protocol {
            reason: format_smolstr!("unexpected polymarket http status {}", s.as_u16()),
        },
    }
}

pub(crate) async fn get_json<T: DeserializeOwned>(
    ctx: &VenueContext,
    url: Url,
    is_order_book: bool,
) -> Result<T, MarketError> {
    let request = HttpRequest::get(POLYMARKET_ROUTE_KEY, url, HttpProfile::api());
    execute_json(ctx, request, is_order_book).await
}

pub(crate) async fn post_json<Req: Serialize, Resp: DeserializeOwned>(
    ctx: &VenueContext,
    url: Url,
    payload: &Req,
) -> Result<Resp, MarketError> {
    let mut headers = HeaderMap::with_capacity(1);
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let body = Bytes::from(
        serde_json::to_vec(payload).expect("polymarket json request serialization is infallible"),
    );
    let request = HttpRequest {
        route_key: POLYMARKET_ROUTE_KEY,
        method: Method::POST,
        url,
        profile: HttpProfile::api(),
        headers,
        body: Some(body),
    };
    execute_json(ctx, request, false).await
}

async fn execute_json<T: DeserializeOwned>(
    ctx: &VenueContext,
    request: HttpRequest,
    is_order_book: bool,
) -> Result<T, MarketError> {
    let cancel = ctx.transport.lifecycle().token();
    let response = ctx
        .transport
        .http()
        .send(request, &cancel)
        .await
        .map_err(map_transport_error)?;
    if !response.status.is_success() {
        return Err(map_http_status(response.status, is_order_book));
    }
    let body = response
        .read_bytes_limited(HttpProfile::api().max_body_bytes, &cancel)
        .await
        .map_err(map_transport_error)?;
    serde_json::from_slice(&body).map_err(|err| MarketError::Protocol {
        reason: SmolStr::new(err.to_string()),
    })
}
