use std::time::Duration;

use bytes::Bytes;
use kytrix_model::{
    domains::{
        CryptocurrencyEtf, FearAndGreedIndex, FinancialCalendar, FinancialIndicesCatalog,
        PentagonPizzaIndex, ShippingArea, WalletChain, WalletSelection, WalletSelectionsPage,
        XPostsBatch, XSelection, XSelectionsPage, XUserProfile,
    },
    error::{KytrixError, MutationOutcome, MutationUnknown},
};
use kytrix_proto as proto;
use prost::Message as _;
use smol_str::SmolStr;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::ws::codec::{
    decode_cryptocurrency_etf, decode_error_code, decode_eth_wallet_selection,
    decode_eth_wallet_selections, decode_fear_and_greed, decode_financial_calendar,
    decode_financial_indices, decode_pentagon_pizza, decode_sol_wallet_selection,
    decode_sol_wallet_selections, decode_topic, decode_x_posts, decode_x_search_users,
    decode_x_selection, decode_x_selections, encode_topic, protocol_err,
};

pub const DEFAULT_IDLE_GRACE: Duration = Duration::from_secs(30);
pub const DEFAULT_OPERATION_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_PING_INTERVAL_MIN: Duration = Duration::from_secs(225);
pub const DEFAULT_PING_INTERVAL_MAX: Duration = Duration::from_secs(255);
pub const DEFAULT_PONG_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_RECONNECT_BASE: Duration = Duration::from_millis(250);
pub const DEFAULT_RECONNECT_MAX: Duration = Duration::from_secs(8);
pub const DEFAULT_AUTH_RETRY_DELAY: Duration = Duration::from_secs(5);
pub const DEFAULT_AUTH_GRACE_PERIOD: Duration = Duration::from_secs(15);
pub const DEFAULT_MAX_PENDING_RPCS: usize = 32;
pub const DEFAULT_STREAM_CAPACITY: usize = 128;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum SubscriptionTopic {
    News,
    FinancialIndex(SmolStr),
    X,
    EthereumWallet,
    GlobalShippingChokepoint(ShippingArea),
    SolanaWallet,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KytrixClientConfig {
    pub idle_grace: Duration,
    pub operation_timeout: Duration,
    pub ping_interval_min: Duration,
    pub ping_interval_max: Duration,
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
            ping_interval_min: DEFAULT_PING_INTERVAL_MIN,
            ping_interval_max: DEFAULT_PING_INTERVAL_MAX,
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

pub(crate) enum ExternalRpc {
    GetCryptocurrencyEtf(oneshot::Sender<Result<CryptocurrencyEtf, KytrixError>>),
    GetFinancialIndices(oneshot::Sender<Result<FinancialIndicesCatalog, KytrixError>>),
    GetFinancialCalendar(oneshot::Sender<Result<FinancialCalendar, KytrixError>>),
    GetFearAndGreed(oneshot::Sender<Result<FearAndGreedIndex, KytrixError>>),
    GetPentagonPizza(oneshot::Sender<Result<PentagonPizzaIndex, KytrixError>>),
    GetWalletSelections(
        WalletChain,
        oneshot::Sender<Result<WalletSelectionsPage, KytrixError>>,
    ),
    AddWalletSelection(
        WalletChain,
        SmolStr,
        oneshot::Sender<MutationOutcome<WalletSelection>>,
    ),
    RemoveWalletSelection(WalletChain, SmolStr, oneshot::Sender<MutationOutcome<()>>),
    SearchXUsers(
        SmolStr,
        oneshot::Sender<Result<Vec<XUserProfile>, KytrixError>>,
    ),
    GetXSelections(oneshot::Sender<Result<XSelectionsPage, KytrixError>>),
    AddXSelection(SmolStr, oneshot::Sender<MutationOutcome<XSelection>>),
    RemoveXSelection(SmolStr, oneshot::Sender<MutationOutcome<()>>),
    GetXPosts(oneshot::Sender<Result<XPostsBatch, KytrixError>>),
}

impl ExternalRpc {
    pub(crate) fn into_wire_and_waiter(self, id: u32) -> (Bytes, ExternalWaiter) {
        let (req, waiter) = match self {
            Self::GetCryptocurrencyEtf(tx) => (
                proto::request::Request::GetCryptocurrencyEtfRequest(
                    proto::GetCryptocurrencyEtfRequest {},
                ),
                ExternalWaiter::GetCryptocurrencyEtf(tx),
            ),
            Self::GetFinancialIndices(tx) => (
                proto::request::Request::GetFinancialIndicesRequest(
                    proto::GetFinancialIndicesRequest {},
                ),
                ExternalWaiter::GetFinancialIndices(tx),
            ),
            Self::GetFinancialCalendar(tx) => (
                proto::request::Request::GetFinancialCalendarRequest(
                    proto::GetFinancialCalendarRequest {},
                ),
                ExternalWaiter::GetFinancialCalendar(tx),
            ),
            Self::GetFearAndGreed(tx) => (
                proto::request::Request::GetCoinMarketCapFearAndGreedIndexRequest(
                    proto::GetCoinMarketCapFearAndGreedIndexRequest {},
                ),
                ExternalWaiter::GetFearAndGreed(tx),
            ),
            Self::GetPentagonPizza(tx) => (
                proto::request::Request::GetPentagonPizzaIndexRequest(
                    proto::GetPentagonPizzaIndexRequest {},
                ),
                ExternalWaiter::GetPentagonPizza(tx),
            ),
            Self::GetWalletSelections(WalletChain::Ethereum, tx) => (
                proto::request::Request::GetEthereumWalletSelectionsRequest(
                    proto::GetEthereumWalletSelectionsRequest {},
                ),
                ExternalWaiter::GetWalletSelections(WalletChain::Ethereum, tx),
            ),
            Self::GetWalletSelections(WalletChain::Solana, tx) => (
                proto::request::Request::GetSolanaWalletSelectionsRequest(
                    proto::GetSolanaWalletSelectionsRequest {},
                ),
                ExternalWaiter::GetWalletSelections(WalletChain::Solana, tx),
            ),
            Self::AddWalletSelection(WalletChain::Ethereum, address, tx) => (
                proto::request::Request::AddEthereumWalletSelectionRequest(
                    proto::AddEthereumWalletSelectionRequest {
                        address: address.to_string(),
                    },
                ),
                ExternalWaiter::AddWalletSelection(WalletChain::Ethereum, tx),
            ),
            Self::AddWalletSelection(WalletChain::Solana, address, tx) => (
                proto::request::Request::AddSolanaWalletSelectionRequest(
                    proto::AddSolanaWalletSelectionRequest {
                        address: address.to_string(),
                    },
                ),
                ExternalWaiter::AddWalletSelection(WalletChain::Solana, tx),
            ),
            Self::RemoveWalletSelection(WalletChain::Ethereum, address, tx) => (
                proto::request::Request::RemoveEthereumWalletSelectionRequest(
                    proto::RemoveEthereumWalletSelectionRequest {
                        address: address.to_string(),
                    },
                ),
                ExternalWaiter::RemoveWalletSelection(WalletChain::Ethereum, tx),
            ),
            Self::RemoveWalletSelection(WalletChain::Solana, address, tx) => (
                proto::request::Request::RemoveSolanaWalletSelectionRequest(
                    proto::RemoveSolanaWalletSelectionRequest {
                        address: address.to_string(),
                    },
                ),
                ExternalWaiter::RemoveWalletSelection(WalletChain::Solana, tx),
            ),
            Self::SearchXUsers(query, tx) => (
                proto::request::Request::SearchXUserRequest(proto::SearchXUserRequest {
                    query: query.to_string(),
                }),
                ExternalWaiter::SearchXUsers(tx),
            ),
            Self::GetXSelections(tx) => (
                proto::request::Request::GetXUserSelectionsRequest(
                    proto::GetXUserSelectionsRequest {},
                ),
                ExternalWaiter::GetXSelections(tx),
            ),
            Self::AddXSelection(username, tx) => (
                proto::request::Request::AddXUserSelectionRequest(
                    proto::AddXUserSelectionRequest {
                        username: username.to_string(),
                    },
                ),
                ExternalWaiter::AddXSelection(tx),
            ),
            Self::RemoveXSelection(x_user_id, tx) => (
                proto::request::Request::RemoveXUserSelectionRequest(
                    proto::RemoveXUserSelectionRequest {
                        x_user_id: x_user_id.to_string(),
                    },
                ),
                ExternalWaiter::RemoveXSelection(tx),
            ),
            Self::GetXPosts(tx) => (
                proto::request::Request::GetXPostsRequest(proto::GetXPostsRequest {}),
                ExternalWaiter::GetXPosts(tx),
            ),
        };
        let bytes = encode_request(id, req);
        (bytes, waiter)
    }

    pub(crate) fn fail(self, failure: RpcFailure) {
        let (_, waiter) = self.into_wire_and_waiter(1);
        waiter.fail(failure);
    }
}

pub(crate) enum ExternalWaiter {
    GetCryptocurrencyEtf(oneshot::Sender<Result<CryptocurrencyEtf, KytrixError>>),
    GetFinancialIndices(oneshot::Sender<Result<FinancialIndicesCatalog, KytrixError>>),
    GetFinancialCalendar(oneshot::Sender<Result<FinancialCalendar, KytrixError>>),
    GetFearAndGreed(oneshot::Sender<Result<FearAndGreedIndex, KytrixError>>),
    GetPentagonPizza(oneshot::Sender<Result<PentagonPizzaIndex, KytrixError>>),
    GetWalletSelections(
        WalletChain,
        oneshot::Sender<Result<WalletSelectionsPage, KytrixError>>,
    ),
    AddWalletSelection(
        WalletChain,
        oneshot::Sender<MutationOutcome<WalletSelection>>,
    ),
    RemoveWalletSelection(WalletChain, oneshot::Sender<MutationOutcome<()>>),
    SearchXUsers(oneshot::Sender<Result<Vec<XUserProfile>, KytrixError>>),
    GetXSelections(oneshot::Sender<Result<XSelectionsPage, KytrixError>>),
    AddXSelection(oneshot::Sender<MutationOutcome<XSelection>>),
    RemoveXSelection(oneshot::Sender<MutationOutcome<()>>),
    GetXPosts(oneshot::Sender<Result<XPostsBatch, KytrixError>>),
}

impl ExternalWaiter {
    pub(crate) fn fail(self, failure: RpcFailure) {
        match self {
            Self::GetCryptocurrencyEtf(tx) => {
                let _ = tx.send(Err(failure.into_kytrix_error()));
            }
            Self::GetFinancialIndices(tx) => {
                let _ = tx.send(Err(failure.into_kytrix_error()));
            }
            Self::GetFinancialCalendar(tx) => {
                let _ = tx.send(Err(failure.into_kytrix_error()));
            }
            Self::GetFearAndGreed(tx) => {
                let _ = tx.send(Err(failure.into_kytrix_error()));
            }
            Self::GetPentagonPizza(tx) => {
                let _ = tx.send(Err(failure.into_kytrix_error()));
            }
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

    pub(crate) fn resolve(self, payload: proto::response::Response) {
        if let proto::response::Response::Error(err) = payload {
            self.fail(decode_error_code(err.code));
            return;
        }
        match (self, payload) {
            (
                Self::GetCryptocurrencyEtf(tx),
                proto::response::Response::GetCryptocurrencyEtfResponse(resp),
            ) => {
                let _ = tx.send(decode_cryptocurrency_etf(resp));
            }
            (
                Self::GetFinancialIndices(tx),
                proto::response::Response::GetFinancialIndicesResponse(resp),
            ) => {
                let _ = tx.send(decode_financial_indices(resp));
            }
            (
                Self::GetFinancialCalendar(tx),
                proto::response::Response::GetFinancialCalendar(resp),
            ) => {
                let _ = tx.send(decode_financial_calendar(resp));
            }
            (
                Self::GetFearAndGreed(tx),
                proto::response::Response::GetCoinMarketCapFearAndGreedIndex(resp),
            ) => {
                let _ = tx.send(decode_fear_and_greed(resp));
            }
            (
                Self::GetPentagonPizza(tx),
                proto::response::Response::GetPentagonPizzaIndex(resp),
            ) => {
                let _ = tx.send(decode_pentagon_pizza(resp));
            }
            (
                Self::GetWalletSelections(WalletChain::Ethereum, tx),
                proto::response::Response::GetEthereumWalletSelectionsResponse(resp),
            ) => {
                let _ = tx.send(decode_eth_wallet_selections(resp));
            }
            (
                Self::GetWalletSelections(WalletChain::Solana, tx),
                proto::response::Response::GetSolanaWalletSelectionsResponse(resp),
            ) => {
                let _ = tx.send(decode_sol_wallet_selections(resp));
            }
            (
                Self::AddWalletSelection(WalletChain::Ethereum, tx),
                proto::response::Response::AddEthereumWalletSelectionResponse(resp),
            ) => {
                let out = match decode_eth_wallet_selection(resp) {
                    Ok(sel) => MutationOutcome::Confirmed(sel),
                    Err(_) => MutationOutcome::Unknown(MutationUnknown::Protocol),
                };
                let _ = tx.send(out);
            }
            (
                Self::AddWalletSelection(WalletChain::Solana, tx),
                proto::response::Response::AddSolanaWalletSelectionResponse(resp),
            ) => {
                let out = match decode_sol_wallet_selection(resp) {
                    Ok(sel) => MutationOutcome::Confirmed(sel),
                    Err(_) => MutationOutcome::Unknown(MutationUnknown::Protocol),
                };
                let _ = tx.send(out);
            }
            (
                Self::RemoveWalletSelection(WalletChain::Ethereum, tx),
                proto::response::Response::RemoveEthereumWalletSelectionResponse(_),
            ) => {
                let _ = tx.send(MutationOutcome::Confirmed(()));
            }
            (
                Self::RemoveWalletSelection(WalletChain::Solana, tx),
                proto::response::Response::RemoveSolanaWalletSelectionResponse(_),
            ) => {
                let _ = tx.send(MutationOutcome::Confirmed(()));
            }
            (Self::SearchXUsers(tx), proto::response::Response::SearchXUserResponse(resp)) => {
                let _ = tx.send(decode_x_search_users(resp));
            }
            (
                Self::GetXSelections(tx),
                proto::response::Response::GetXUserSelectionsResponse(resp),
            ) => {
                let _ = tx.send(decode_x_selections(resp));
            }
            (
                Self::AddXSelection(tx),
                proto::response::Response::AddXUserSelectionResponse(resp),
            ) => {
                let out = match decode_x_selection(resp) {
                    Ok(sel) => MutationOutcome::Confirmed(sel),
                    Err(_) => MutationOutcome::Unknown(MutationUnknown::Protocol),
                };
                let _ = tx.send(out);
            }
            (
                Self::RemoveXSelection(tx),
                proto::response::Response::RemoveXUserSelectionResponse(_),
            ) => {
                let _ = tx.send(MutationOutcome::Confirmed(()));
            }
            (Self::GetXPosts(tx), proto::response::Response::GetXPostsResponse(resp)) => {
                let _ = tx.send(decode_x_posts(resp));
            }
            (waiter, _) => {
                waiter.fail(RpcFailure::Unknown(MutationUnknown::Protocol));
            }
        }
    }
}

pub(crate) fn encode_set_subscriptions(id: u32, topics: &[SubscriptionTopic]) -> Bytes {
    encode_request(
        id,
        proto::request::Request::SetSubscriptionsRequest(proto::SetSubscriptionsRequest {
            topics: topics.iter().map(encode_topic).collect(),
        }),
    )
}

pub(crate) fn encode_reauthenticate(
    id: u32,
    access_token: &Zeroizing<String>,
    dpop_proof: String,
) -> Bytes {
    encode_request(
        id,
        proto::request::Request::ReauthenticateRequest(proto::ReauthenticateRequest {
            access_token: access_token.as_str().to_owned(),
            dpop_proof,
        }),
    )
}

pub(crate) fn decode_set_subscriptions_response(
    payload: proto::response::Response,
) -> Result<Vec<SubscriptionTopic>, KytrixError> {
    match payload {
        proto::response::Response::Error(err) => {
            Err(decode_error_code(err.code).into_kytrix_error())
        }
        proto::response::Response::SetSubscriptionsResponse(resp) => {
            let mut topics = Vec::with_capacity(resp.topics.len());
            for topic in resp.topics {
                topics.push(decode_topic(topic)?);
            }
            Ok(topics)
        }
        _ => Err(protocol_err("unexpected set subscriptions response")),
    }
}

pub(crate) fn decode_reauthenticate_response(
    payload: proto::response::Response,
) -> Result<(), KytrixError> {
    match payload {
        proto::response::Response::Error(err) => {
            Err(decode_error_code(err.code).into_kytrix_error())
        }
        proto::response::Response::ReauthenticateResponse(_) => Ok(()),
        _ => Err(protocol_err("unexpected reauthenticate response")),
    }
}

fn encode_request(id: u32, request: proto::request::Request) -> Bytes {
    let envelope = proto::Request {
        id,
        request: Some(request),
    };
    Bytes::from(envelope.encode_to_vec())
}
