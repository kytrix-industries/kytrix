use std::time::Duration;

use bytes::Bytes;
use kytrix_model::{
    domains::{ShippingArea, WalletChain, WalletSelection, XPostsBatch, XSelection, XUserProfile},
    error::{KytrixError, MutationOutcome, MutationUnknown},
};
use smol_str::SmolStr;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::{
    wire::{codec::encode_client_frame_into, schema as wire},
    ws::codec::{
        decode_error_code, decode_topic, decode_topic_error, decode_wallet_selections,
        decode_x_posts_batch, decode_x_selections, decode_x_user_profiles, encode_topic,
        encode_wallet_chain, protocol_err,
    },
};

pub const DEFAULT_IDLE_GRACE: Duration = Duration::from_secs(30);
pub const DEFAULT_OPERATION_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(15);
pub const DEFAULT_PONG_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_RECONNECT_BASE: Duration = Duration::from_millis(250);
pub const DEFAULT_RECONNECT_MAX: Duration = Duration::from_secs(8);
pub const DEFAULT_AUTH_RETRY_DELAY: Duration = Duration::from_secs(5);
pub const DEFAULT_AUTH_GRACE_PERIOD: Duration = Duration::from_secs(15);
pub const DEFAULT_MAX_PENDING_RPCS: usize = 32;
pub const DEFAULT_STREAM_CAPACITY: usize = 128;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum SubscriptionTopic {
    News,
    MarketIndicesCatalog,
    MarketIndex(SmolStr),
    CryptoEtf,
    EconomicCalendar,
    FearAndGreed,
    PentagonPizzaIndex,
    ShippingChokepoints(ShippingArea),
    EthereumWallet,
    SolanaWallet,
    XFeed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KytrixClientConfig {
    pub idle_grace: Duration,
    pub operation_timeout: Duration,
    pub ping_interval: Duration,
    pub pong_timeout: Duration,
    pub reconnect_base: Duration,
    pub reconnect_max: Duration,
    pub auth_retry_delay: Duration,
    pub auth_grace_period: Duration,
    pub max_pending_rpcs: usize,
    pub stream_capacity: usize,
}

impl Default for KytrixClientConfig {
    fn default() -> Self {
        Self {
            idle_grace: DEFAULT_IDLE_GRACE,
            operation_timeout: DEFAULT_OPERATION_TIMEOUT,
            ping_interval: DEFAULT_PING_INTERVAL,
            pong_timeout: DEFAULT_PONG_TIMEOUT,
            reconnect_base: DEFAULT_RECONNECT_BASE,
            reconnect_max: DEFAULT_RECONNECT_MAX,
            auth_retry_delay: DEFAULT_AUTH_RETRY_DELAY,
            auth_grace_period: DEFAULT_AUTH_GRACE_PERIOD,
            max_pending_rpcs: DEFAULT_MAX_PENDING_RPCS,
            stream_capacity: DEFAULT_STREAM_CAPACITY,
        }
    }
}

pub(crate) struct RequestIdGen {
    next: u32,
}

impl RequestIdGen {
    pub(crate) const fn new() -> Self {
        Self::starting_at(1)
    }

    pub(crate) const fn starting_at(start: u32) -> Self {
        Self { next: start }
    }

    pub(crate) fn next_id(&mut self) -> u32 {
        let id = self.next;
        self.next = if id == u32::MAX { 1 } else { id + 1 };
        id
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum RpcFailure {
    Rejected(KytrixError),
    Unknown(MutationUnknown),
}

impl RpcFailure {
    pub(crate) fn into_kytrix_error(self) -> KytrixError {
        match self {
            Self::Rejected(err) => err,
            Self::Unknown(unknown) => match unknown {
                MutationUnknown::Timeout => KytrixError::Timeout,
                MutationUnknown::Disconnected => KytrixError::Network {
                    reason: SmolStr::new_static("websocket disconnected"),
                },
                MutationUnknown::Read => KytrixError::Network {
                    reason: SmolStr::new_static("websocket read failed"),
                },
                MutationUnknown::Write => KytrixError::Network {
                    reason: SmolStr::new_static("websocket write failed"),
                },
                MutationUnknown::Protocol => KytrixError::Protocol {
                    reason: SmolStr::new_static("websocket protocol error"),
                },
                MutationUnknown::RouteChanged => KytrixError::RouteChanged,
                MutationUnknown::Authentication => KytrixError::Authentication,
                MutationUnknown::ServerUnknown => KytrixError::Protocol {
                    reason: SmolStr::new_static("server reported mutation unknown"),
                },
            },
        }
    }

    pub(crate) fn into_mutation_outcome<T>(self) -> MutationOutcome<T> {
        match self {
            Self::Rejected(err) => MutationOutcome::Rejected(err),
            Self::Unknown(unknown) => MutationOutcome::Unknown(unknown),
        }
    }
}

pub(crate) struct DecodedSubscriptionsAck {
    pub accepted: Vec<SubscriptionTopic>,
    pub rejected: Vec<(SubscriptionTopic, KytrixError)>,
}

pub(crate) enum ExternalRpc {
    GetWalletSelections(
        WalletChain,
        oneshot::Sender<Result<Vec<WalletSelection>, KytrixError>>,
    ),
    AddWalletSelection(
        WalletChain,
        SmolStr,
        oneshot::Sender<MutationOutcome<Vec<WalletSelection>>>,
    ),
    RemoveWalletSelection(
        WalletChain,
        SmolStr,
        oneshot::Sender<MutationOutcome<Vec<WalletSelection>>>,
    ),
    SearchXUsers(
        SmolStr,
        oneshot::Sender<Result<Vec<XUserProfile>, KytrixError>>,
    ),
    GetXSelections(oneshot::Sender<Result<Vec<XSelection>, KytrixError>>),
    AddXSelection(u64, oneshot::Sender<MutationOutcome<Vec<XSelection>>>),
    RemoveXSelection(u64, oneshot::Sender<MutationOutcome<Vec<XSelection>>>),
    GetXPosts(
        Option<u64>,
        Option<u16>,
        oneshot::Sender<Result<XPostsBatch, KytrixError>>,
    ),
}

impl ExternalRpc {
    pub(crate) fn into_wire_and_waiter(
        self,
        id: u32,
        buf: &mut bitcode::Buffer,
    ) -> Result<(Bytes, ExternalWaiter), KytrixError> {
        let (req, waiter) = match self {
            Self::GetWalletSelections(chain, tx) => (
                wire::ClientRequest::ListWalletSelections {
                    chain: encode_wallet_chain(chain),
                },
                ExternalWaiter::GetWalletSelections(chain, tx),
            ),
            Self::AddWalletSelection(chain, address, tx) => (
                wire::ClientRequest::AddWalletSelection {
                    chain: encode_wallet_chain(chain),
                    address: address.to_string(),
                },
                ExternalWaiter::AddWalletSelection(chain, tx),
            ),
            Self::RemoveWalletSelection(chain, address, tx) => (
                wire::ClientRequest::RemoveWalletSelection {
                    chain: encode_wallet_chain(chain),
                    address: address.to_string(),
                },
                ExternalWaiter::RemoveWalletSelection(chain, tx),
            ),
            Self::SearchXUsers(query, tx) => (
                wire::ClientRequest::SearchXUsers {
                    query: query.to_string(),
                },
                ExternalWaiter::SearchXUsers(tx),
            ),
            Self::GetXSelections(tx) => (
                wire::ClientRequest::ListXSelections,
                ExternalWaiter::GetXSelections(tx),
            ),
            Self::AddXSelection(x_user_id, tx) => (
                wire::ClientRequest::AddXSelection { x_user_id },
                ExternalWaiter::AddXSelection(tx),
            ),
            Self::RemoveXSelection(x_user_id, tx) => (
                wire::ClientRequest::RemoveXSelection { x_user_id },
                ExternalWaiter::RemoveXSelection(tx),
            ),
            Self::GetXPosts(x_user_id, limit, tx) => (
                wire::ClientRequest::GetXPosts { x_user_id, limit },
                ExternalWaiter::GetXPosts(tx),
            ),
        };
        let bytes = encode_client_request(id, req, buf)?;
        Ok((bytes, waiter))
    }

    pub(crate) fn fail(self, failure: RpcFailure) {
        let waiter = match self {
            Self::GetWalletSelections(chain, tx) => ExternalWaiter::GetWalletSelections(chain, tx),
            Self::AddWalletSelection(chain, _, tx) => ExternalWaiter::AddWalletSelection(chain, tx),
            Self::RemoveWalletSelection(chain, _, tx) => {
                ExternalWaiter::RemoveWalletSelection(chain, tx)
            }
            Self::SearchXUsers(_, tx) => ExternalWaiter::SearchXUsers(tx),
            Self::GetXSelections(tx) => ExternalWaiter::GetXSelections(tx),
            Self::AddXSelection(_, tx) => ExternalWaiter::AddXSelection(tx),
            Self::RemoveXSelection(_, tx) => ExternalWaiter::RemoveXSelection(tx),
            Self::GetXPosts(_, _, tx) => ExternalWaiter::GetXPosts(tx),
        };
        waiter.fail(failure);
    }
}

pub(crate) enum ExternalWaiter {
    GetWalletSelections(
        WalletChain,
        oneshot::Sender<Result<Vec<WalletSelection>, KytrixError>>,
    ),
    AddWalletSelection(
        WalletChain,
        oneshot::Sender<MutationOutcome<Vec<WalletSelection>>>,
    ),
    RemoveWalletSelection(
        WalletChain,
        oneshot::Sender<MutationOutcome<Vec<WalletSelection>>>,
    ),
    SearchXUsers(oneshot::Sender<Result<Vec<XUserProfile>, KytrixError>>),
    GetXSelections(oneshot::Sender<Result<Vec<XSelection>, KytrixError>>),
    AddXSelection(oneshot::Sender<MutationOutcome<Vec<XSelection>>>),
    RemoveXSelection(oneshot::Sender<MutationOutcome<Vec<XSelection>>>),
    GetXPosts(oneshot::Sender<Result<XPostsBatch, KytrixError>>),
}

impl ExternalWaiter {
    pub(crate) fn fail(self, failure: RpcFailure) {
        match self {
            Self::GetWalletSelections(_, tx) => {
                let _ = tx.send(Err(failure.into_kytrix_error()));
            }
            Self::AddWalletSelection(_, tx) => {
                let _ = tx.send(failure.into_mutation_outcome());
            }
            Self::RemoveWalletSelection(_, tx) => {
                let _ = tx.send(failure.into_mutation_outcome());
            }
            Self::SearchXUsers(tx) => {
                let _ = tx.send(Err(failure.into_kytrix_error()));
            }
            Self::GetXSelections(tx) => {
                let _ = tx.send(Err(failure.into_kytrix_error()));
            }
            Self::AddXSelection(tx) => {
                let _ = tx.send(failure.into_mutation_outcome());
            }
            Self::RemoveXSelection(tx) => {
                let _ = tx.send(failure.into_mutation_outcome());
            }
            Self::GetXPosts(tx) => {
                let _ = tx.send(Err(failure.into_kytrix_error()));
            }
        }
    }

    pub(crate) fn resolve(self, result: Result<wire::ResponsePayload, wire::ErrorCode>) {
        let payload = match result {
            Ok(payload) => payload,
            Err(code) => {
                self.fail(decode_error_code(code));
                return;
            }
        };
        match (self, payload) {
            (
                Self::GetWalletSelections(expected_chain, tx),
                wire::ResponsePayload::WalletSelections(items),
            ) => {
                let _ = tx.send(decode_wallet_selections(expected_chain, items));
            }
            (
                Self::AddWalletSelection(expected_chain, tx),
                wire::ResponsePayload::WalletSelections(items),
            ) => {
                let out = match decode_wallet_selections(expected_chain, items) {
                    Ok(sels) => MutationOutcome::Confirmed(sels),
                    Err(_) => MutationOutcome::Unknown(MutationUnknown::Protocol),
                };
                let _ = tx.send(out);
            }
            (
                Self::RemoveWalletSelection(expected_chain, tx),
                wire::ResponsePayload::WalletSelections(items),
            ) => {
                let out = match decode_wallet_selections(expected_chain, items) {
                    Ok(sels) => MutationOutcome::Confirmed(sels),
                    Err(_) => MutationOutcome::Unknown(MutationUnknown::Protocol),
                };
                let _ = tx.send(out);
            }
            (Self::SearchXUsers(tx), wire::ResponsePayload::XUsers(profiles)) => {
                let _ = tx.send(decode_x_user_profiles(profiles));
            }
            (Self::GetXSelections(tx), wire::ResponsePayload::XSelections(selections)) => {
                let _ = tx.send(decode_x_selections(selections));
            }
            (Self::AddXSelection(tx), wire::ResponsePayload::XSelections(selections)) => {
                let out = match decode_x_selections(selections) {
                    Ok(sels) => MutationOutcome::Confirmed(sels),
                    Err(_) => MutationOutcome::Unknown(MutationUnknown::Protocol),
                };
                let _ = tx.send(out);
            }
            (Self::RemoveXSelection(tx), wire::ResponsePayload::XSelections(selections)) => {
                let out = match decode_x_selections(selections) {
                    Ok(sels) => MutationOutcome::Confirmed(sels),
                    Err(_) => MutationOutcome::Unknown(MutationUnknown::Protocol),
                };
                let _ = tx.send(out);
            }
            (Self::GetXPosts(tx), wire::ResponsePayload::XPosts(batch)) => {
                let _ = tx.send(decode_x_posts_batch(batch));
            }
            (waiter, _) => {
                waiter.fail(RpcFailure::Unknown(MutationUnknown::Protocol));
            }
        }
    }
}

pub(crate) fn encode_set_subscriptions(
    id: u32,
    topics: &[SubscriptionTopic],
    buf: &mut bitcode::Buffer,
) -> Result<Bytes, KytrixError> {
    encode_client_request(
        id,
        wire::ClientRequest::SetSubscriptions {
            topics: topics.iter().map(encode_topic).collect(),
        },
        buf,
    )
}

pub(crate) fn encode_reauthenticate(
    id: u32,
    access_token: &Zeroizing<String>,
    dpop_proof: String,
    buf: &mut bitcode::Buffer,
) -> Result<Bytes, KytrixError> {
    encode_client_request(
        id,
        wire::ClientRequest::Reauthenticate {
            access_token: access_token.as_str().to_owned(),
            dpop_proof,
        },
        buf,
    )
}

pub(crate) fn decode_set_subscriptions_response(
    result: Result<wire::ResponsePayload, wire::ErrorCode>,
) -> Result<DecodedSubscriptionsAck, KytrixError> {
    match result {
        Err(code) => Err(decode_error_code(code).into_kytrix_error()),
        Ok(wire::ResponsePayload::SubscriptionsAck { accepted, rejected }) => {
            let mut decoded_accepted = Vec::with_capacity(accepted.len());
            for topic in accepted {
                decoded_accepted.push(decode_topic(topic)?);
            }
            let mut decoded_rejected = Vec::with_capacity(rejected.len());
            for item in rejected {
                decoded_rejected.push((decode_topic(item.topic)?, decode_topic_error(item.error)));
            }
            Ok(DecodedSubscriptionsAck {
                accepted: decoded_accepted,
                rejected: decoded_rejected,
            })
        }
        Ok(_) => Err(protocol_err("unexpected set subscriptions response")),
    }
}

pub(crate) fn decode_reauthenticate_response(
    result: Result<wire::ResponsePayload, wire::ErrorCode>,
) -> Result<(), KytrixError> {
    match result {
        Err(code) => Err(decode_error_code(code).into_kytrix_error()),
        Ok(wire::ResponsePayload::Ack) => Ok(()),
        Ok(_) => Err(protocol_err("unexpected reauthenticate response")),
    }
}

pub(crate) fn encode_client_request(
    id: u32,
    request: wire::ClientRequest,
    buf: &mut bitcode::Buffer,
) -> Result<Bytes, KytrixError> {
    let frame = wire::ClientFrame { id, request };
    encode_client_frame_into(&frame, buf).map_err(|_| protocol_err("client frame encode failed"))
}
