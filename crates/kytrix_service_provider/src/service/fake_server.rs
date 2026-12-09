use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use futures::SinkExt as _;
use hyper::{Request, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use kytrix_proto as proto_response;
use kytrix_proto::{
    Event, Request as ClientRequest, ServerMessage, event as proto_event,
    request::Request as ClientRequestKind, server_message, types::v1 as proto_types,
};
use prost::Message;
use tokio::{net::TcpListener, runtime::Handle, sync::broadcast, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use url::Url;
use yawc::{Frame, OpCode, WebSocket};

use crate::service::engine::ErrorCode;

#[derive(Clone, Debug)]
pub struct FakeServiceState {
    pub fear_and_greed: Result<proto_types::CoinMarketCapFearAndGreedIndex, ErrorCode>,
    pub etf: Result<proto_types::CryptocurrencyEtf, ErrorCode>,
    pub financial_calendar: Result<proto_types::FinancialCalendar, ErrorCode>,
    pub financial_indices: Result<proto_types::FinancialIndices, ErrorCode>,
    pub pentagon_pizza: Result<proto_types::PentagonPizzaIndex, ErrorCode>,
    pub eth_selections: Vec<proto_types::EthereumWalletSelection>,
    pub eth_limit: u32,
    pub eth_error: Option<ErrorCode>,
    pub sol_selections: Vec<proto_types::SolanaWalletSelection>,
    pub sol_limit: u32,
    pub sol_error: Option<ErrorCode>,
    pub x_selections: Vec<proto_types::XUserSelection>,
    pub x_limit: u32,
    pub x_posts: proto_types::XPosts,
    pub x_search_profiles: Vec<proto_types::XUserProfile>,
    pub x_error: Option<ErrorCode>,
    pub subscribe_error: Option<ErrorCode>,
    pub financial_index_limit: u32,
}

impl Default for FakeServiceState {
    fn default() -> Self {
        Self {
            fear_and_greed: Ok(proto_types::CoinMarketCapFearAndGreedIndex::default()),
            etf: Ok(proto_types::CryptocurrencyEtf::default()),
            financial_calendar: Ok(proto_types::FinancialCalendar::default()),
            financial_indices: Ok(proto_types::FinancialIndices::default()),
            pentagon_pizza: Ok(proto_types::PentagonPizzaIndex::default()),
            eth_selections: Vec::new(),
            eth_limit: 5,
            eth_error: None,
            sol_selections: Vec::new(),
            sol_limit: 5,
            sol_error: None,
            x_selections: Vec::new(),
            x_limit: 5,
            x_posts: proto_types::XPosts::default(),
            x_search_profiles: Vec::new(),
            x_error: None,
            subscribe_error: None,
            financial_index_limit: 20,
        }
    }
}

pub struct FakeKytrixServer {
    pub url: Url,
    pub state: Arc<Mutex<FakeServiceState>>,
    event_sender: broadcast::Sender<ServerMessage>,
    cancellation: CancellationToken,
    task: JoinHandle<()>,
}

impl FakeKytrixServer {
    pub fn spawn_on(runtime: &Handle, initial: FakeServiceState) -> Self {
        let state = Arc::new(Mutex::new(initial));
        let (event_sender, _) = broadcast::channel::<ServerMessage>(64);
        let cancellation = CancellationToken::new();
        let (url, listener) = runtime.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("fake kytrix server bind");
            let addr = listener.local_addr().expect("fake kytrix addr");
            let url = Url::parse(&format!("ws://{addr}")).expect("fake kytrix url");
            (url, listener)
        });

        let task_state = Arc::clone(&state);
        let task_events = event_sender.clone();
        let task_cancel = cancellation.clone();
        let rt = runtime.clone();
        let task = runtime.spawn(async move {
            loop {
                let accepted = tokio::select! {
                    () = task_cancel.cancelled() => break,
                    accepted = listener.accept() => accepted,
                };
                let Ok((stream, _)) = accepted else { break };
                let conn_state = Arc::clone(&task_state);
                let conn_events = task_events.clone();
                let conn_rt = rt.clone();
                rt.spawn(async move {
                    let service = service_fn(move |mut request: Request<Incoming>| {
                        let st = Arc::clone(&conn_state);
                        let ev_tx = conn_events.clone();
                        let ws_rt = conn_rt.clone();
                        async move {
                            let (response, upgrade) = WebSocket::upgrade(&mut request)?;
                            ws_rt.spawn(async move {
                                let Ok(mut websocket) = upgrade.await else {
                                    return;
                                };
                                let mut ev_rx = ev_tx.subscribe();
                                let limit = st
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .financial_index_limit;
                                let session_msg = build_session_state(limit);
                                if websocket
                                    .send(Frame::binary(session_msg.encode_to_vec()))
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                                loop {
                                    let frame = tokio::select! {
                                        frame = websocket.next_frame() => {
                                            let Ok(frame) = frame else { return };
                                            frame
                                        }
                                        msg = ev_rx.recv() => {
                                            let Ok(msg) = msg else { return };
                                            if websocket
                                                .send(Frame::binary(msg.encode_to_vec()))
                                                .await
                                                .is_err()
                                            {
                                                return;
                                            }
                                            continue;
                                        }
                                    };
                                    if frame.opcode() != OpCode::Binary {
                                        continue;
                                    }
                                    let Ok(req) = ClientRequest::decode(frame.payload().as_ref())
                                    else {
                                        return;
                                    };
                                    let Some(kind) = req.request else {
                                        return;
                                    };
                                    let resp_body = {
                                        let mut guard = st
                                            .lock()
                                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                                        handle_request(&mut guard, kind)
                                    };
                                    let envelope = ServerMessage {
                                        message: Some(server_message::Message::Response(
                                            proto_response::Response {
                                                id: req.id,
                                                response: Some(resp_body),
                                            },
                                        )),
                                    };
                                    if websocket
                                        .send(Frame::binary(envelope.encode_to_vec()))
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                            });
                            Ok::<_, yawc::WebSocketError>(response)
                        }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .with_upgrades()
                        .await;
                });
            }
        });

        Self {
            url,
            state,
            event_sender,
            cancellation,
            task,
        }
    }

    pub fn push_event(&self, event: proto_event::Event) {
        let _ = self.event_sender.send(ServerMessage {
            message: Some(server_message::Message::Event(Event { event: Some(event) })),
        });
    }

    pub fn push_message(&self, message: ServerMessage) {
        let _ = self.event_sender.send(message);
    }
}

impl Drop for FakeKytrixServer {
    fn drop(&mut self) {
        self.cancellation.cancel();
        self.task.abort();
    }
}

fn error_resp(code: ErrorCode) -> proto_response::response::Response {
    proto_response::response::Response::Error(proto_response::ErrorResponse { code: code as i32 })
}

fn handle_request(
    state: &mut FakeServiceState,
    kind: ClientRequestKind,
) -> proto_response::response::Response {
    match kind {
        ClientRequestKind::SetSubscriptionsRequest(set) => {
            if let Some(err) = state.subscribe_error {
                return error_resp(err);
            }
            proto_response::response::Response::SetSubscriptionsResponse(
                proto_response::SetSubscriptionsResponse { topics: set.topics },
            )
        }
        ClientRequestKind::ReauthenticateRequest(_) => {
            proto_response::response::Response::ReauthenticateResponse(
                proto_response::ReauthenticateResponse {},
            )
        }
        ClientRequestKind::GetCoinMarketCapFearAndGreedIndexRequest(_) => {
            match &state.fear_and_greed {
                Ok(v) => proto_response::response::Response::GetCoinMarketCapFearAndGreedIndex(
                    proto_response::GetCoinMarketCapFearAndGreedIndexResponse {
                        coin_market_cap_fear_and_greed_index: Some(v.clone()),
                    },
                ),
                Err(code) => error_resp(*code),
            }
        }
        ClientRequestKind::GetCryptocurrencyEtfRequest(_) => match &state.etf {
            Ok(v) => proto_response::response::Response::GetCryptocurrencyEtfResponse(
                proto_response::GetCryptocurrencyEtfResponse {
                    cryptocurrency_etf: Some(v.clone()),
                },
            ),
            Err(code) => error_resp(*code),
        },
        ClientRequestKind::GetFinancialCalendarRequest(_) => match &state.financial_calendar {
            Ok(v) => proto_response::response::Response::GetFinancialCalendar(
                proto_response::GetFinancialCalendarResponse {
                    financial_calendar: Some(v.clone()),
                },
            ),
            Err(code) => error_resp(*code),
        },
        ClientRequestKind::GetFinancialIndicesRequest(_) => match &state.financial_indices {
            Ok(v) => proto_response::response::Response::GetFinancialIndicesResponse(
                proto_response::GetFinancialIndicesResponse {
                    indices: Some(v.clone()),
                },
            ),
            Err(code) => error_resp(*code),
        },
        ClientRequestKind::GetPentagonPizzaIndexRequest(_) => match &state.pentagon_pizza {
            Ok(v) => proto_response::response::Response::GetPentagonPizzaIndex(
                proto_response::GetPentagonPizzaIndexResponse {
                    pentagon_pizza_index: Some(*v),
                },
            ),
            Err(code) => error_resp(*code),
        },
        ClientRequestKind::GetEthereumWalletSelectionsRequest(_) => {
            if let Some(code) = state.eth_error {
                return error_resp(code);
            }
            proto_response::response::Response::GetEthereumWalletSelectionsResponse(
                proto_response::GetEthereumWalletSelectionsResponse {
                    selections: state.eth_selections.clone(),
                    ethereum_wallet_monitor_address_limit: state.eth_limit,
                },
            )
        }
        ClientRequestKind::AddEthereumWalletSelectionRequest(req) => {
            if let Some(code) = state.eth_error {
                return error_resp(code);
            }
            let sel = proto_types::EthereumWalletSelection {
                address: req.address.to_ascii_lowercase(),
                created_at: 1,
            };
            if !state
                .eth_selections
                .iter()
                .any(|s| s.address == sel.address)
            {
                state.eth_selections.push(sel.clone());
            }
            proto_response::response::Response::AddEthereumWalletSelectionResponse(
                proto_response::AddEthereumWalletSelectionResponse {
                    selection: Some(sel),
                },
            )
        }
        ClientRequestKind::RemoveEthereumWalletSelectionRequest(req) => {
            if let Some(code) = state.eth_error {
                return error_resp(code);
            }
            let target = req.address.to_ascii_lowercase();
            state.eth_selections.retain(|s| s.address != target);
            proto_response::response::Response::RemoveEthereumWalletSelectionResponse(
                proto_response::RemoveEthereumWalletSelectionResponse {},
            )
        }
        ClientRequestKind::GetSolanaWalletSelectionsRequest(_) => {
            if let Some(code) = state.sol_error {
                return error_resp(code);
            }
            proto_response::response::Response::GetSolanaWalletSelectionsResponse(
                proto_response::GetSolanaWalletSelectionsResponse {
                    selections: state.sol_selections.clone(),
                    solana_wallet_monitor_address_limit: state.sol_limit,
                },
            )
        }
        ClientRequestKind::AddSolanaWalletSelectionRequest(req) => {
            if let Some(code) = state.sol_error {
                return error_resp(code);
            }
            let sel = proto_types::SolanaWalletSelection {
                address: req.address,
                created_at: 1,
            };
            if !state
                .sol_selections
                .iter()
                .any(|s| s.address == sel.address)
            {
                state.sol_selections.push(sel.clone());
            }
            proto_response::response::Response::AddSolanaWalletSelectionResponse(
                proto_response::AddSolanaWalletSelectionResponse {
                    selection: Some(sel),
                },
            )
        }
        ClientRequestKind::RemoveSolanaWalletSelectionRequest(req) => {
            if let Some(code) = state.sol_error {
                return error_resp(code);
            }
            state.sol_selections.retain(|s| s.address != req.address);
            proto_response::response::Response::RemoveSolanaWalletSelectionResponse(
                proto_response::RemoveSolanaWalletSelectionResponse {},
            )
        }
        ClientRequestKind::GetXUserSelectionsRequest(_) => {
            if let Some(code) = state.x_error {
                return error_resp(code);
            }
            proto_response::response::Response::GetXUserSelectionsResponse(
                proto_response::GetXUserSelectionsResponse {
                    selections: state.x_selections.clone(),
                    x_account_limit: state.x_limit,
                },
            )
        }
        ClientRequestKind::AddXUserSelectionRequest(req) => {
            if let Some(code) = state.x_error {
                return error_resp(code);
            }
            let profile = state
                .x_search_profiles
                .iter()
                .find(|p| p.username.eq_ignore_ascii_case(&req.username))
                .cloned()
                .unwrap_or_else(|| proto_types::XUserProfile {
                    x_user_id: format!("1000{}", state.x_selections.len() + 1),
                    username: req.username.clone(),
                    display_name: req.username.clone(),
                    ..proto_types::XUserProfile::default()
                });
            let sel = proto_types::XUserSelection {
                x_user_id: profile.x_user_id.clone(),
                selection_status: proto_types::XUserSelectionStatus::Active as i32,
                created_at: 1,
                updated_at: 1,
                profile: Some(profile),
            };
            if !state
                .x_selections
                .iter()
                .any(|s| s.x_user_id == sel.x_user_id)
            {
                state.x_selections.push(sel.clone());
            }
            proto_response::response::Response::AddXUserSelectionResponse(
                proto_response::AddXUserSelectionResponse {
                    selection: Some(sel),
                },
            )
        }
        ClientRequestKind::RemoveXUserSelectionRequest(req) => {
            if let Some(code) = state.x_error {
                return error_resp(code);
            }
            state.x_selections.retain(|s| s.x_user_id != req.x_user_id);
            proto_response::response::Response::RemoveXUserSelectionResponse(
                proto_response::RemoveXUserSelectionResponse {},
            )
        }
        ClientRequestKind::GetXPostsRequest(_) => {
            if let Some(code) = state.x_error {
                return error_resp(code);
            }
            proto_response::response::Response::GetXPostsResponse(
                proto_response::GetXPostsResponse {
                    posts: Some(state.x_posts.clone()),
                },
            )
        }
        ClientRequestKind::SearchXUserRequest(req) => {
            if let Some(code) = state.x_error {
                return error_resp(code);
            }
            let q = req.query.trim().to_ascii_lowercase();
            let profiles = state
                .x_search_profiles
                .iter()
                .filter(|p| {
                    q.is_empty()
                        || p.username.to_ascii_lowercase().contains(&q)
                        || p.display_name.to_ascii_lowercase().contains(&q)
                })
                .cloned()
                .collect();
            proto_response::response::Response::SearchXUserResponse(
                proto_response::SearchXUserResponse { profiles },
            )
        }
    }
}

fn build_session_state(financial_index_limit: u32) -> ServerMessage {
    let bool_val = |v: bool| proto_types::EntitlementFeatureValue {
        value: Some(proto_types::entitlement_feature_value::Value::Enabled(v)),
    };
    let limit_val = |v: u32| proto_types::EntitlementFeatureValue {
        value: Some(proto_types::entitlement_feature_value::Value::Limit(v)),
    };
    let feat =
        |key: &str, vt: proto_types::EntitlementFeatureValueType| proto_types::EntitlementFeature {
            key: key.to_owned(),
            display_name_zh: key.to_owned(),
            display_name_en: key.to_owned(),
            description: String::new(),
            value_type: vt as i32,
            unit: String::new(),
            min_value: 0,
            max_value: 0,
            sort_order: 0,
        };
    ServerMessage {
        message: Some(server_message::Message::SessionState(
            proto_response::SessionState {
                entitlement_revision: 1,
                entitlement_plan_code: proto_types::EntitlementPlanCode::Free as i32,
                entitlement_values: HashMap::from([
                    ("news".to_owned(), bool_val(true)),
                    ("global_shipping_chokepoint".to_owned(), bool_val(true)),
                    (
                        "financial_indices".to_owned(),
                        limit_val(financial_index_limit),
                    ),
                    ("ethereum_wallet_monitoring".to_owned(), limit_val(5)),
                    ("solana_wallet_monitoring".to_owned(), limit_val(5)),
                ]),
                entitlement_features: vec![
                    feat("news", proto_types::EntitlementFeatureValueType::Bool),
                    feat(
                        "global_shipping_chokepoint",
                        proto_types::EntitlementFeatureValueType::Bool,
                    ),
                    feat(
                        "financial_indices",
                        proto_types::EntitlementFeatureValueType::Limit,
                    ),
                    feat(
                        "ethereum_wallet_monitoring",
                        proto_types::EntitlementFeatureValueType::Limit,
                    ),
                    feat(
                        "solana_wallet_monitoring",
                        proto_types::EntitlementFeatureValueType::Limit,
                    ),
                ],
                next_change_at: None,
            },
        )),
    }
}
