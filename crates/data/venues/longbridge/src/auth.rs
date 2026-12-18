use hmac::{Hmac, KeyInit, Mac};
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use market_model::{error::MarketError, venue::VenueId};
use market_runtime::adapter::VenueContext;
use serde::Deserialize;
use sha1::{Digest, Sha1};
use sha2::Sha256;
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::http::{HttpProfile, HttpRequest};
use zeroize::Zeroizing;

use crate::{
    credentials::LongbridgeCredentials,
    endpoints::{LongbridgeEndpoints, longbridge_route_key, map_transport_error},
};

const HEADER_AUTHORIZATION: HeaderName = HeaderName::from_static("authorization");
const HEADER_API_KEY: HeaderName = HeaderName::from_static("x-api-key");
const HEADER_TIMESTAMP: HeaderName = HeaderName::from_static("x-timestamp");
const HEADER_API_SIGNATURE: HeaderName = HeaderName::from_static("x-api-signature");
const SIGNED_HEADERS: &str = "authorization;x-api-key;x-timestamp";
const SOCKET_TOKEN_MAX_BODY_BYTES: usize = 1024 * 1024;

pub struct SocketToken {
    pub otp: Zeroizing<String>,
    pub limit: u32,
    pub online: u32,
}

#[derive(Deserialize)]
struct SocketTokenEnvelope {
    code: i64,
    #[serde(default)]
    message: Option<SmolStr>,
    #[serde(default)]
    data: Option<SocketTokenData>,
}

#[derive(Deserialize)]
struct SocketTokenData {
    otp: String,
    limit: u32,
    online: u32,
}

pub fn sign_request(
    method: &Method,
    path: &str,
    query: &str,
    body: &[u8],
    creds: &LongbridgeCredentials,
    timestamp_secs: i64,
) -> Result<HeaderMap, MarketError> {
    let ts_str = format_smolstr!("{timestamp_secs}");
    let body_hash = if body.is_empty() {
        String::new()
    } else {
        const_hex::encode(Sha1::digest(body))
    };

    let mut canonical = Zeroizing::new(String::with_capacity(
        method.as_str().len()
            + path.len()
            + query.len()
            + creds.access_token.len()
            + creds.app_key.len()
            + ts_str.len()
            + body_hash.len()
            + 96,
    ));
    canonical.push_str(method.as_str());
    canonical.push('|');
    canonical.push_str(path);
    canonical.push('|');
    canonical.push_str(query);
    canonical.push_str("|authorization:");
    canonical.push_str(creds.access_token.as_str());
    canonical.push_str("\nx-api-key:");
    canonical.push_str(creds.app_key.as_str());
    canonical.push_str("\nx-timestamp:");
    canonical.push_str(ts_str.as_str());
    canonical.push_str("\n|");
    canonical.push_str(SIGNED_HEADERS);
    canonical.push('|');
    canonical.push_str(&body_hash);

    let canonical_sha1 = const_hex::encode(Sha1::digest(canonical.as_bytes()));
    let sign_payload = format!("HMAC-SHA256|{canonical_sha1}");
    let mut mac = Hmac::<Sha256>::new_from_slice(creds.app_secret.as_bytes())
        .expect("hmac-sha256 accepts any key size");
    mac.update(sign_payload.as_bytes());
    let signature_hex = const_hex::encode(mac.finalize().into_bytes());
    let signature_header =
        format!("HMAC-SHA256 SignedHeaders={SIGNED_HEADERS}, Signature={signature_hex}");

    let auth_value = HeaderValue::from_str(creds.access_token.as_str())
        .map_err(|_| MarketError::CredentialsRequired(VenueId::Longbridge))?;
    let key_value = HeaderValue::from_str(creds.app_key.as_str())
        .map_err(|_| MarketError::CredentialsRequired(VenueId::Longbridge))?;

    let mut headers = creds.base_headers();
    headers.insert(HEADER_AUTHORIZATION, auth_value);
    headers.insert(HEADER_API_KEY, key_value);
    headers.insert(
        HEADER_TIMESTAMP,
        HeaderValue::from_str(ts_str.as_str()).expect("timestamp is ascii"),
    );
    headers.insert(
        HEADER_API_SIGNATURE,
        HeaderValue::from_str(&signature_header).expect("signature is ascii"),
    );
    Ok(headers)
}

pub(crate) async fn fetch_socket_token(
    ctx: &VenueContext,
    endpoints: &LongbridgeEndpoints,
    creds: &LongbridgeCredentials,
    cancel: &CancellationToken,
) -> Result<SocketToken, MarketError> {
    let url = endpoints.socket_token_url()?;
    let now_secs = jiff::Timestamp::now().as_second();
    let headers = sign_request(
        &Method::GET,
        url.path(),
        url.query().unwrap_or(""),
        &[],
        creds,
        now_secs,
    )?;

    let response = ctx
        .transport
        .http()
        .send(
            HttpRequest {
                route_key: longbridge_route_key(),
                method: Method::GET,
                url,
                profile: HttpProfile::api(),
                headers,
                body: None,
            },
            cancel,
        )
        .await
        .map_err(map_transport_error)?;

    if response.status == StatusCode::UNAUTHORIZED || response.status == StatusCode::FORBIDDEN {
        return Err(MarketError::CredentialsRequired(VenueId::Longbridge));
    }
    if response.status == StatusCode::TOO_MANY_REQUESTS {
        return Err(MarketError::RateLimited);
    }
    if !response.status.is_success() {
        return Err(MarketError::Network {
            reason: format_smolstr!("socket token http {}", response.status.as_u16()),
            retryable: response.status.is_server_error(),
        });
    }

    let raw = response
        .read_bytes_limited(SOCKET_TOKEN_MAX_BODY_BYTES, cancel)
        .await
        .map_err(map_transport_error)?;

    let envelope: SocketTokenEnvelope =
        serde_json::from_slice(&raw).map_err(|_| MarketError::Protocol {
            reason: SmolStr::new_static("invalid socket token json"),
        })?;

    if envelope.code != 0 {
        let reason = match envelope.message {
            Some(msg) if !msg.trim().is_empty() => msg,
            _ => format_smolstr!("socket token code {}", envelope.code),
        };
        return Err(MarketError::Protocol { reason });
    }

    let data = envelope.data.ok_or(MarketError::Protocol {
        reason: SmolStr::new_static("socket token missing data"),
    })?;
    let otp = Zeroizing::new(data.otp);
    if otp.is_empty() {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("socket token empty otp"),
        });
    }
    if data.online >= data.limit {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("longbridge quote connection limit reached"),
        });
    }

    Ok(SocketToken {
        otp,
        limit: data.limit,
        online: data.online,
    })
}
