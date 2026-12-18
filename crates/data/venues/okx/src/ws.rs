use std::sync::Arc;

use data_core::stream::{
    DataStream, StreamCloseReason, StreamEvent, StreamProducer, StreamState, data_stream_channel,
};
use http::HeaderMap;
use market_model::{
    error::MarketError, instrument::ListingKey, market::OrderBookUpdate, venue::VenueId,
};
use market_runtime::{
    adapter::VenueContext,
    ws_pool::{WsConnKey, WsSession, WsSubscription},
};
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;
use transport::ws::WsMessage;

use crate::{
    dto::{OkxWsArg, OkxWsBookDto, OkxWsBookPush, OkxWsHeader, OkxWsOpRequest, OkxWsPushArg},
    endpoints::{OKX_ROUTE_KEY, OkxEndpoints, okx_heartbeat},
    parse::parse_ws_book,
};

pub(crate) const WS_SUB_CAPACITY: usize = 256;

#[derive(Clone, Copy)]
pub(crate) enum OkxWsTarget {
    Public,
    Business,
}

pub(crate) enum OkxWsFilter {
    Instrument {
        channel: SmolStr,
        inst_id: SmolStr,
    },
    InstType {
        channel: SmolStr,
        inst_type: &'static str,
    },
}

impl OkxWsFilter {
    pub(crate) fn matches(&self, arg: &OkxWsPushArg) -> bool {
        match self {
            Self::Instrument { channel, inst_id } => {
                arg.channel == *channel && arg.inst_id.as_deref() == Some(inst_id.as_str())
            }
            Self::InstType { channel, inst_type } => {
                arg.channel == *channel && arg.inst_type.as_deref() == Some(*inst_type)
            }
        }
    }

    pub(crate) fn to_request(&self, id: SmolStr, op: &'static str) -> WsMessage {
        let arg = match self {
            Self::Instrument { channel, inst_id } => OkxWsArg {
                channel: channel.as_str(),
                inst_id: Some(inst_id.as_str()),
                inst_type: None,
            },
            Self::InstType { channel, inst_type } => OkxWsArg {
                channel: channel.as_str(),
                inst_id: None,
                inst_type: Some(inst_type),
            },
        };
        let req = OkxWsOpRequest {
            id,
            op,
            args: [arg],
        };
        let raw = serde_json::to_string(&req).expect("okx ws request serialization is infallible");
        WsMessage::Text(SmolStr::new(raw))
    }
}

pub(crate) enum OkxTextAction {
    Ignore,
    ProtocolError,
    Payload,
}

pub(crate) fn classify_ws_text(text: &str, sub_id: &str, filter: &OkxWsFilter) -> OkxTextAction {
    if text == "pong" {
        return OkxTextAction::Ignore;
    }
    let Ok(header) = serde_json::from_str::<OkxWsHeader>(text) else {
        return OkxTextAction::Ignore;
    };
    if let Some(event) = header.event {
        return if event == "error" && header.id.as_deref() == Some(sub_id) {
            OkxTextAction::ProtocolError
        } else {
            OkxTextAction::Ignore
        };
    }
    if header.arg.as_ref().is_some_and(|arg| filter.matches(arg)) {
        OkxTextAction::Payload
    } else {
        OkxTextAction::Ignore
    }
}

pub(crate) async fn connect_ws(
    ctx: &VenueContext,
    endpoints: &OkxEndpoints,
    target: OkxWsTarget,
) -> Result<Arc<WsSession>, MarketError> {
    let (scope, url) = match target {
        OkxWsTarget::Public => (SmolStr::new_static("public"), endpoints.ws_public_url()),
        OkxWsTarget::Business => (SmolStr::new_static("business"), endpoints.ws_business_url()),
    };
    let key = WsConnKey {
        venue: VenueId::Okx,
        scope,
        url,
        credential_generation: 0,
    };
    ctx.ws_pool
        .get_or_connect(
            key,
            OKX_ROUTE_KEY,
            HeaderMap::new(),
            Some(okx_heartbeat()),
            &ctx.transport.lifecycle().token(),
        )
        .await
}

pub(crate) fn subscribe_session(
    session: Arc<WsSession>,
    sub_id: &SmolStr,
    filter: &OkxWsFilter,
) -> Result<(Arc<WsSession>, WsSubscription, WsMessage, WsMessage), MarketError> {
    let sub_msg = filter.to_request(sub_id.clone(), "subscribe");
    let unsub_msg = filter.to_request(sub_id.clone(), "unsubscribe");
    let ws_sub = session.subscribe(
        WS_SUB_CAPACITY,
        Some(sub_msg.clone()),
        Some(unsub_msg.clone()),
    )?;
    Ok((session, ws_sub, unsub_msg, sub_msg))
}

pub(crate) async fn open_ws_subscription(
    ctx: &VenueContext,
    endpoints: &OkxEndpoints,
    target: OkxWsTarget,
    sub_id: &SmolStr,
    filter: &OkxWsFilter,
) -> Result<(Arc<WsSession>, WsSubscription, WsMessage, WsMessage), MarketError> {
    let session = connect_ws(ctx, endpoints, target).await?;
    subscribe_session(session, sub_id, filter)
}

pub(crate) enum WsPumpStep {
    Payload(SmolStr),
    Status(StreamState),
    Gap,
    Closed(StreamCloseReason),
    Cancelled,
}

pub(crate) async fn next_ws_step(
    raw: &mut DataStream<WsMessage>,
    out_cancel: &CancellationToken,
    sub_id: &str,
    filter: &OkxWsFilter,
) -> WsPumpStep {
    loop {
        tokio::select! {
            biased;
            _ = out_cancel.cancelled() => return WsPumpStep::Cancelled,
            ev = raw.recv() => match ev {
                None => return WsPumpStep::Closed(StreamCloseReason::Disconnected),
                Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                    return WsPumpStep::Closed(reason);
                }
                Some(StreamEvent::Status(state)) => return WsPumpStep::Status(state),
                Some(StreamEvent::GapDetected) => return WsPumpStep::Gap,
                Some(StreamEvent::Item(WsMessage::Text(text))) => {
                    match classify_ws_text(&text, sub_id, filter) {
                        OkxTextAction::Ignore => {}
                        OkxTextAction::ProtocolError => {
                            return WsPumpStep::Closed(StreamCloseReason::Protocol);
                        }
                        OkxTextAction::Payload => return WsPumpStep::Payload(text),
                    }
                }
                Some(StreamEvent::Item(_)) => {}
            },
        }
    }
}

pub(crate) fn spawn_ws_stream<T, F>(
    ctx: &VenueContext,
    ws_sub: WsSubscription,
    sub_id: SmolStr,
    filter: OkxWsFilter,
    parse_items: F,
) -> DataStream<T>
where
    T: Send + 'static,
    F: Fn(&str) -> Vec<T> + Send + 'static,
{
    let (producer, out_stream) = data_stream_channel(WS_SUB_CAPACITY);
    ctx.runtime.spawn(async move {
        let (raw, guard) = ws_sub.into_parts();
        drive_text_stream(raw, producer, sub_id, filter, parse_items).await;
        drop(guard);
    });
    out_stream
}

pub(crate) async fn drive_text_stream<T, F>(
    mut raw: DataStream<WsMessage>,
    producer: StreamProducer<T>,
    sub_id: SmolStr,
    filter: OkxWsFilter,
    parse_items: F,
) where
    F: Fn(&str) -> Vec<T>,
{
    let out_cancel = producer.cancel_token();
    loop {
        match next_ws_step(&mut raw, &out_cancel, &sub_id, &filter).await {
            WsPumpStep::Cancelled => break,
            WsPumpStep::Closed(reason) => {
                producer.close(reason);
                break;
            }
            WsPumpStep::Status(state) => producer.set_state(state),
            WsPumpStep::Gap => producer.mark_gap(),
            WsPumpStep::Payload(payload) => {
                for item in parse_items(&payload) {
                    let _ = producer.try_push(item);
                }
            }
        }
    }
}

pub(crate) struct OkxBookTracker {
    full_snapshot_channel: bool,
    last_seq: Option<u64>,
}

pub(crate) enum BookStep {
    Emit(OrderBookUpdate),
    Ignore,
    ResyncGap,
}

impl OkxBookTracker {
    pub(crate) const fn new(full_snapshot_channel: bool) -> Self {
        Self {
            full_snapshot_channel,
            last_seq: None,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.last_seq = None;
    }

    pub(crate) fn apply(
        &mut self,
        listing: &ListingKey,
        action: Option<&str>,
        dto: &OkxWsBookDto,
    ) -> BookStep {
        let is_snapshot = self.full_snapshot_channel || action == Some("snapshot");
        let Ok(update) = parse_ws_book(listing.clone(), is_snapshot, dto) else {
            return BookStep::Ignore;
        };
        if is_snapshot {
            self.last_seq = Some(update.last_sequence);
            return BookStep::Emit(update);
        }
        let Some(expected_prev) = self.last_seq else {
            return BookStep::Ignore;
        };
        if dto.prev_seq_id == Some(dto.seq_id as i64)
            && update.last_sequence == expected_prev
            && update.bids.is_empty()
            && update.asks.is_empty()
        {
            return BookStep::Ignore;
        }
        if update.previous_sequence != Some(expected_prev) {
            self.last_seq = None;
            return BookStep::ResyncGap;
        }
        self.last_seq = Some(update.last_sequence);
        BookStep::Emit(update)
    }
}

pub(crate) struct BookPumpConfig {
    pub session: Option<Arc<WsSession>>,
    pub sub_id: SmolStr,
    pub listing: ListingKey,
    pub filter: OkxWsFilter,
    pub tracker: OkxBookTracker,
    pub unsub_msg: WsMessage,
    pub resub_msg: WsMessage,
}

pub(crate) fn spawn_book_stream(
    ctx: &VenueContext,
    ws_sub: WsSubscription,
    cfg: BookPumpConfig,
) -> DataStream<OrderBookUpdate> {
    let (producer, out_stream) = data_stream_channel(WS_SUB_CAPACITY);
    ctx.runtime.spawn(async move {
        let (raw, guard) = ws_sub.into_parts();
        drive_book_stream(raw, producer, cfg).await;
        drop(guard);
    });
    out_stream
}

pub(crate) async fn drive_book_stream(
    mut raw: DataStream<WsMessage>,
    producer: StreamProducer<OrderBookUpdate>,
    mut cfg: BookPumpConfig,
) {
    let out_cancel = producer.cancel_token();
    loop {
        match next_ws_step(&mut raw, &out_cancel, &cfg.sub_id, &cfg.filter).await {
            WsPumpStep::Cancelled => break,
            WsPumpStep::Closed(reason) => {
                producer.close(reason);
                break;
            }
            WsPumpStep::Status(state) => producer.set_state(state),
            WsPumpStep::Gap => {
                cfg.tracker.reset();
                producer.mark_gap();
            }
            WsPumpStep::Payload(payload) => {
                let Ok(push) = serde_json::from_str::<OkxWsBookPush>(&payload) else {
                    continue;
                };
                let action = push.action.as_deref();
                for dto in &push.data {
                    match cfg.tracker.apply(&cfg.listing, action, dto) {
                        BookStep::Emit(update) => {
                            let _ = producer.try_push(update);
                        }
                        BookStep::Ignore => {}
                        BookStep::ResyncGap => {
                            producer.mark_gap();
                            if let Some(sess) = &cfg.session {
                                let _ = sess.send(cfg.unsub_msg.clone()).await;
                                let _ = sess.send(cfg.resub_msg.clone()).await;
                            }
                            break;
                        }
                    }
                }
            }
        }
    }
}
