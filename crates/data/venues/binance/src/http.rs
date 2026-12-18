use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use data_core::decimal::{Decimal, parse_non_negative_decimal, parse_positive_decimal};
use http::StatusCode;
use market_model::{error::MarketError, market::OrderBookLevel};
use market_runtime::adapter::VenueContext;
use serde::de::DeserializeOwned;
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
};
use url::Url;

use crate::{dto::BinanceErrorEnvelope, endpoints::BINANCE_ROUTE_KEY};

pub(crate) async fn get_bytes(
    ctx: &VenueContext,
    url: Url,
    cancel: &CancellationToken,
) -> Result<Bytes, MarketError> {
    let request = HttpRequest::get(BINANCE_ROUTE_KEY, url, HttpProfile::api());
    let response = ctx
        .transport
        .http()
        .send(request, cancel)
        .await
        .map_err(map_transport_error)?;
    let status = response.status;
    let body = response
        .read_bytes_limited(HttpProfile::api().max_body_bytes, cancel)
        .await
        .map_err(map_transport_error)?;
    if !status.is_success() {
        return Err(map_http_error(status, &body));
    }
    Ok(body)
}

pub(crate) async fn get_json<T: DeserializeOwned>(
    ctx: &VenueContext,
    url: Url,
    cancel: &CancellationToken,
) -> Result<T, MarketError> {
    let body = get_bytes(ctx, url, cancel).await?;
    serde_json::from_slice(&body).map_err(protocol_parse_error)
}

pub(crate) fn protocol_parse_error(err: serde_json::Error) -> MarketError {
    MarketError::Protocol {
        reason: format_smolstr!("invalid binance json: {err}"),
    }
}

pub(crate) fn map_http_error(status: StatusCode, body: &[u8]) -> MarketError {
    if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::IM_A_TEAPOT {
        return MarketError::RateLimited;
    }
    if let Ok(env) = serde_json::from_slice::<BinanceErrorEnvelope>(body) {
        if env.code == -1003 {
            return MarketError::RateLimited;
        }
        let reason = format_smolstr!("binance error {}: {}", env.code, env.msg);
        if (-1099..=-1000).contains(&env.code) || status.is_server_error() {
            return MarketError::Network {
                reason,
                retryable: true,
            };
        }
        return MarketError::InvalidRequest { reason };
    }
    let reason = format_smolstr!("binance http {}", status.as_u16());
    if status.is_server_error() {
        MarketError::Network {
            reason,
            retryable: true,
        }
    } else {
        MarketError::Protocol { reason }
    }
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

pub(crate) fn parse_req_non_negative(
    raw: &str,
    field: &'static str,
) -> Result<Decimal, MarketError> {
    parse_non_negative_decimal(raw).ok_or_else(|| MarketError::Protocol {
        reason: format_smolstr!("invalid binance decimal for {field}"),
    })
}

pub(crate) fn parse_req_positive(raw: &str, field: &'static str) -> Result<Decimal, MarketError> {
    parse_positive_decimal(raw).ok_or_else(|| MarketError::Protocol {
        reason: format_smolstr!("invalid positive binance decimal for {field}"),
    })
}

pub(crate) fn parse_opt_non_negative(
    raw: Option<&str>,
    field: &'static str,
) -> Result<Option<Decimal>, MarketError> {
    match raw {
        Some(text) => parse_req_non_negative(text, field).map(Some),
        None => Ok(None),
    }
}

pub(crate) fn parse_levels(
    raw: &[[SmolStr; 2]],
    drop_zero_qty: bool,
) -> Result<Vec<OrderBookLevel>, MarketError> {
    let mut levels = Vec::with_capacity(raw.len());
    for entry in raw {
        let price = parse_req_positive(&entry[0], "price")?;
        let quantity = parse_req_non_negative(&entry[1], "quantity")?;
        if drop_zero_qty && quantity.is_zero() {
            continue;
        }
        levels.push(OrderBookLevel { price, quantity });
    }
    Ok(levels)
}

pub(crate) fn sort_levels(bids: &mut [OrderBookLevel], asks: &mut [OrderBookLevel]) {
    bids.sort_by_key(|a| std::cmp::Reverse(a.price));
    asks.sort_by_key(|a| a.price);
}

pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
