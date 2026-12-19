use std::sync::Arc;

use bytes::Bytes;
use data_core::stream::{
    DataStream, StreamEvent, StreamProducer, StreamState, data_stream_channel,
};
use http::{
    HeaderMap, HeaderValue, Method, StatusCode,
    header::{CONTENT_TYPE, RETRY_AFTER},
};
use market_model::{error::MarketError, venue::VenueId};
use market_runtime::{
    adapter::VenueContext,
    ws_pool::{KeepaliveSpec, WsConnKey, WsSession, WsSubscription},
};
use serde::{Serialize, de::DeserializeOwned};
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
    proxy::router::RouteKey,
    ws::WsMessage,
};
use url::Url;

use crate::{
    config::{HyperliquidEndpoints, RateLimitConfig},
    rate_limit::RateLimiter,
    wire::WsSubMessage,
};

pub(crate) const ROUTE_KEY_HYPERLIQUID: &str = "venue:hyperliquid";
const PING_PAYLOAD: &str = r#"{"method":"ping"}"#;
const DEFAULT_STREAM_CAPACITY: usize = 256;

pub(crate) struct HyperliquidClient {
    endpoints: HyperliquidEndpoints,
    limiter: RateLimiter,
}

impl HyperliquidClient {
    pub(crate) fn new(endpoints: HyperliquidEndpoints, rate_limit: RateLimitConfig) -> Self {
        Self {
            endpoints,
            limiter: RateLimiter::new(rate_limit),
        }
    }

    pub(crate) fn endpoints(&self) -> &HyperliquidEndpoints {
        &self.endpoints
    }

    pub(crate) async fn post_info<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        ctx: &VenueContext,
        req: &Req,
        weight: u32,
        cancel: &CancellationToken,
    ) -> Result<Resp, MarketError> {
        let payload = serde_json::to_vec(req).expect("typed hyperliquid request is serializable");
        let raw = self
            .post_info_bytes(ctx, Bytes::from(payload), weight, cancel)
            .await?;
        decode_json_response(&raw)
    }

    pub(crate) async fn post_info_bytes(
        &self,
        ctx: &VenueContext,
        body: Bytes,
        weight: u32,
        cancel: &CancellationToken,
    ) -> Result<Bytes, MarketError> {
        let url = Url::parse(self.endpoints.info_url.as_str()).map_err(|_| {
            MarketError::InvalidRequest {
                reason: SmolStr::new_static("invalid hyperliquid info url"),
            }
        })?;

        let mut headers = HeaderMap::with_capacity(1);
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

        let mut attempt = 0u32;
        loop {
            self.limiter.acquire(weight, cancel).await?;
            let request = HttpRequest {
                route_key: RouteKey::new_static(ROUTE_KEY_HYPERLIQUID),
                method: Method::POST,
                url: url.clone(),
                profile: HttpProfile::api(),
                headers: headers.clone(),
                body: Some(body.clone()),
            };
            let response = ctx
                .transport
                .http()
                .send(request, cancel)
                .await
                .map_err(map_transport_error)?;

            if response.status == StatusCode::TOO_MANY_REQUESTS {
                if attempt >= self.limiter.max_retries() {
                    return Err(MarketError::RateLimited);
                }
                let retry_after = response
                    .headers
                    .get(RETRY_AFTER)
                    .and_then(|v| v.to_str().ok());
                let delay = self.limiter.retry_delay(attempt, retry_after);
                attempt += 1;
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(MarketError::Cancelled),
                    _ = tokio::time::sleep(delay) => {}
                }
                continue;
            }

            if response.status.is_server_error() {
                return Err(MarketError::Network {
                    reason: format_smolstr!("hyperliquid http {}", response.status.as_u16()),
                    retryable: true,
                });
            }

            if !response.status.is_success() {
                return Err(MarketError::Protocol {
                    reason: format_smolstr!("hyperliquid http {}", response.status.as_u16()),
                });
            }

            return response
                .read_bytes_limited(HttpProfile::api().max_body_bytes, cancel)
                .await
                .map_err(map_transport_error);
        }
    }

    pub(crate) async fn ws_session(
        &self,
        ctx: &VenueContext,
    ) -> Result<Arc<WsSession>, MarketError> {
        let key = WsConnKey {
            venue: VenueId::Hyperliquid,
            scope: SmolStr::new_static("main"),
            url: self.endpoints.ws_url.clone(),
            credential_generation: 0,
        };
        let keepalive = KeepaliveSpec {
            interval: self.endpoints.heartbeat_interval,
            send_while_active: false,
            payload: WsMessage::Text(SmolStr::new_static(PING_PAYLOAD)),
        };
        let cancel = ctx.transport.lifecycle().token();
        ctx.ws_pool
            .get_or_connect(
                key,
                RouteKey::new_static(ROUTE_KEY_HYPERLIQUID),
                HeaderMap::new(),
                Some(keepalive),
                &cancel,
            )
            .await
    }

    pub(crate) async fn open_subscription(
        &self,
        ctx: &VenueContext,
        sub_json: String,
        unsub_json: String,
    ) -> Result<WsSubscription, MarketError> {
        let session = self.ws_session(ctx).await?;
        register_ws_sub(&session, sub_json, unsub_json)
    }

    pub(crate) async fn subscribe_ws<Sub, Out, State, OnText>(
        &self,
        ctx: &VenueContext,
        sub: Sub,
        state: State,
        on_gap: fn(&mut State),
        mut on_text: OnText,
    ) -> Result<DataStream<Out>, MarketError>
    where
        Sub: Serialize,
        Out: Send + 'static,
        State: Send + 'static,
        OnText: FnMut(&str, &mut State, &StreamProducer<Out>) + Send + 'static,
    {
        let sub_json = serde_json::to_string(&WsSubMessage {
            method: "subscribe",
            subscription: &sub,
        })
        .expect("typed ws subscribe message is serializable");
        let unsub_json = serde_json::to_string(&WsSubMessage {
            method: "unsubscribe",
            subscription: &sub,
        })
        .expect("typed ws unsubscribe message is serializable");
        let ws_sub = self.open_subscription(ctx, sub_json, unsub_json).await?;
        let (mut raw_stream, guard) = ws_sub.into_parts();
        let (producer, out_stream) = data_stream_channel(DEFAULT_STREAM_CAPACITY);
        let out_cancel = producer.cancel_token();

        ctx.runtime.spawn(async move {
            let _guard = guard;
            let mut local_state = state;
            while let Some(ev) = tokio::select! {
                biased;
                _ = out_cancel.cancelled() => None,
                incoming = raw_stream.recv() => incoming,
            } {
                match ev {
                    StreamEvent::GapDetected => {
                        on_gap(&mut local_state);
                        producer.mark_gap();
                    }
                    StreamEvent::Status(StreamState::Closed(reason)) => {
                        producer.close(reason);
                        return;
                    }
                    StreamEvent::Status(status) => {
                        producer.set_state(status);
                    }
                    StreamEvent::Item(WsMessage::Text(text)) => {
                        on_text(text.as_str(), &mut local_state, &producer);
                    }
                    StreamEvent::Item(_) => {}
                }
            }
        });

        Ok(out_stream)
    }
}

pub(crate) fn noop_gap<S>(_state: &mut S) {}

pub(crate) fn decode_json_response<Resp: DeserializeOwned>(
    raw: &[u8],
) -> Result<Resp, MarketError> {
    serde_json::from_slice(raw).map_err(invalid_json_error)
}

fn invalid_json_error(_: serde_json::Error) -> MarketError {
    MarketError::Protocol {
        reason: SmolStr::new_static("failed to decode hyperliquid json response"),
    }
}

pub(crate) fn register_ws_sub(
    session: &WsSession,
    sub_json: String,
    unsub_json: String,
) -> Result<WsSubscription, MarketError> {
    session.subscribe(
        DEFAULT_STREAM_CAPACITY,
        Some(WsMessage::Text(SmolStr::new(sub_json))),
        Some(WsMessage::Text(SmolStr::new(unsub_json))),
    )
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
