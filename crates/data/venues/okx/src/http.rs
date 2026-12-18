use bytes::Bytes;
use http::StatusCode;
use market_model::error::MarketError;
use market_runtime::adapter::VenueContext;
use serde::de::DeserializeOwned;
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
};
use url::Url;

use crate::{
    dto::{OkxEnvelope, OkxErrorEnvelope},
    endpoints::OKX_ROUTE_KEY,
};

pub(crate) async fn get_okx_data<T: DeserializeOwned>(
    ctx: &VenueContext,
    url: Url,
    cancel: &CancellationToken,
) -> Result<Vec<T>, MarketError> {
    let body = fetch_okx_body(ctx, url, cancel).await?;
    decode_okx_envelope(&body)
}

pub(crate) async fn fetch_okx_body(
    ctx: &VenueContext,
    url: Url,
    cancel: &CancellationToken,
) -> Result<Bytes, MarketError> {
    let profile = HttpProfile::api();
    let request = HttpRequest::get(OKX_ROUTE_KEY, url, profile);
    let response = ctx
        .transport
        .http()
        .send(request, cancel)
        .await
        .map_err(map_transport_error)?;
    let status = response.status;
    let body = response
        .read_bytes_limited(profile.max_body_bytes, cancel)
        .await
        .map_err(map_transport_error)?;
    validate_okx_http(status, &body)?;
    Ok(body)
}

pub(crate) fn validate_okx_http(status: StatusCode, body: &[u8]) -> Result<(), MarketError> {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(MarketError::RateLimited);
    }
    if !status.is_success() {
        if let Ok(err_env) = serde_json::from_slice::<OkxErrorEnvelope>(body)
            && err_env.code != "0"
        {
            return Err(map_okx_code(&err_env.code, &err_env.msg));
        }
        let reason = format_smolstr!("okx http status {}", status.as_u16());
        return if status.is_server_error() {
            Err(MarketError::Network {
                reason,
                retryable: true,
            })
        } else {
            Err(MarketError::Protocol { reason })
        };
    }
    let Ok(header) = serde_json::from_slice::<OkxErrorEnvelope>(body) else {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("malformed okx json response"),
        });
    };
    if header.code != "0" {
        return Err(map_okx_code(&header.code, &header.msg));
    }
    Ok(())
}

pub(crate) fn decode_okx_envelope<T: DeserializeOwned>(body: &[u8]) -> Result<Vec<T>, MarketError> {
    let Ok(envelope) = serde_json::from_slice::<OkxEnvelope<T>>(body) else {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("malformed okx json data"),
        });
    };
    Ok(envelope.data)
}

pub(crate) fn map_okx_code(code: &str, msg: &str) -> MarketError {
    match code {
        "50011" => MarketError::RateLimited,
        "50001" | "50004" | "50005" | "50013" | "50026" => MarketError::Network {
            reason: format_okx_error(code, msg),
            retryable: true,
        },
        _ => MarketError::Protocol {
            reason: format_okx_error(code, msg),
        },
    }
}

fn format_okx_error(code: &str, msg: &str) -> SmolStr {
    let trimmed = msg.trim();
    if trimmed.is_empty() {
        format_smolstr!("okx error {code}")
    } else {
        format_smolstr!("okx error {code}: {trimmed}")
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
