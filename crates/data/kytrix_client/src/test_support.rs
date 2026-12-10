use std::{
    collections::VecDeque,
    convert::Infallible,
    future::poll_fn,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use ahash::AHashMap;
use bytes::{Bytes, BytesMut};
use futures::{SinkExt, StreamExt};
use http::{HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode};
use hyper::{
    body::{Body, Frame as HyperFrame, Incoming, SizeHint},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use kytrix_model::{PlanCode, WalletKind};
use kytrix_proto as proto;
use parking_lot::Mutex;
use prost::Message as _;
use serde::Serialize;
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    net::TcpListener,
    runtime::Handle,
    sync::{broadcast, watch},
};
use tokio_util::sync::CancellationToken;
use url::Url;
use yawc::{
    WebSocket,
    close::CloseCode,
    frame::{Frame, OpCode},
};

use crate::endpoints::KytrixEndpoints;

pub struct BytesBody {
    data: Option<Bytes>,
}

impl BytesBody {
    pub fn new(bytes: Bytes) -> Self {
        let data = if bytes.is_empty() { None } else { Some(bytes) };
        Self { data }
    }

    pub fn empty() -> Self {
        Self { data: None }
    }
}

impl Body for BytesBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<HyperFrame<Self::Data>, Self::Error>>> {
        match self.data.take() {
            Some(bytes) => Poll::Ready(Some(Ok(HyperFrame::data(bytes)))),
            None => Poll::Ready(None),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        let len = self.data.as_ref().map_or(0, Bytes::len) as u64;
        SizeHint::with_exact(len)
    }
}

#[derive(Clone, Debug)]
pub struct FakeHttpReply {
    pub status: StatusCode,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Bytes,
    pub delay: Duration,
}

impl FakeHttpReply {
    pub fn ok_json(body: impl Into<Bytes>) -> Self {
        Self {
            status: StatusCode::OK,
            headers: vec![(
                http::header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            )],
            body: body.into(),
            delay: Duration::ZERO,
        }
    }

    pub fn status_body(status: StatusCode, body: impl Into<Bytes>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
            delay: Duration::ZERO,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RecordedHttpRequest {
    pub path: SmolStr,
    pub headers: HeaderMap,
    pub body: Bytes,
}

#[derive(Clone, Debug)]
pub enum ServerPush {
    Proto(proto::ServerMessage),
    RawBinary(Bytes),
    Text(String),
    Ping(Bytes),
    Pong(Bytes),
    Continuation(Bytes),
    Close,
}

pub enum WsAction {
    Reply(proto::response::Response),
    Ignore,
    Close,
    RawBinary(Bytes),
    Text(String),
}

pub type WsHandler = Arc<dyn Fn(proto::Request) -> WsAction + Send + Sync>;

pub struct FakeServerState {
    pub default_user_id: SmolStr,
    pub default_wallet_kind: WalletKind,
    pub default_wallet_address: SmolStr,
    pub default_plan: PlanCode,
    pub default_expires_in: u64,
    pub token_responses: VecDeque<FakeHttpReply>,
    pub handoff_responses: VecDeque<FakeHttpReply>,
    pub media_routes: AHashMap<SmolStr, FakeHttpReply>,
    pub token_requests: Vec<RecordedHttpRequest>,
    pub revoke_requests: Vec<RecordedHttpRequest>,
    pub handoff_requests: Vec<RecordedHttpRequest>,
    pub ws_handshakes: Vec<HeaderMap>,
    pub ws_requests: Vec<proto::Request>,
    pub ws_reject_connect_count: usize,
    pub ws_send_session_state_on_connect: Option<proto::SessionState>,
    pub ws_handler: Option<WsHandler>,
}

impl Default for FakeServerState {
    fn default() -> Self {
        Self {
            default_user_id: SmolStr::new_static("11111111-2222-3333-4444-555555555555"),
            default_wallet_kind: WalletKind::Ethereum,
            default_wallet_address: SmolStr::new_static(
                "0x0123456789abcdef0123456789abcdef01234567",
            ),
            default_plan: PlanCode::Pro,
            default_expires_in: 600,
            token_responses: VecDeque::new(),
            handoff_responses: VecDeque::new(),
            media_routes: AHashMap::new(),
            token_requests: Vec::new(),
            revoke_requests: Vec::new(),
            handoff_requests: Vec::new(),
            ws_handshakes: Vec::new(),
            ws_requests: Vec::new(),
            ws_reject_connect_count: 0,
            ws_send_session_state_on_connect: None,
            ws_handler: None,
        }
    }
}

#[derive(Serialize)]
struct DefaultTokenPayload<'a> {
    access_token: String,
    token_type: &'static str,
    expires_in: u64,
    refresh_token: String,
    scope: &'static str,
    kytrix_user_id: &'a str,
    kytrix_wallet_kind: WalletKind,
    kytrix_wallet_address: &'a str,
    kytrix_plan_code: PlanCode,
}

#[derive(Serialize)]
struct DefaultHandoffPayload<'a> {
    code: &'a str,
}

pub struct FakeKytrixServer {
    http_addr: SocketAddr,
    ws_addr: SocketAddr,
    state: Arc<Mutex<FakeServerState>>,
    push_tx: broadcast::Sender<ServerPush>,
    auto_pong_tx: watch::Sender<bool>,
    ws_connections: Arc<AtomicUsize>,
    shutdown: CancellationToken,
}

impl FakeKytrixServer {
    pub async fn start(runtime: Handle) -> Self {
        let http_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake http listener");
        let http_addr = http_listener.local_addr().expect("fake http local addr");

        let ws_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake ws listener");
        let ws_addr = ws_listener.local_addr().expect("fake ws local addr");

        let state = Arc::new(Mutex::new(FakeServerState::default()));
        let (push_tx, _) = broadcast::channel(128);
        let (auto_pong_tx, _) = watch::channel(true);
        let ws_connections = Arc::new(AtomicUsize::new(0));
        let token_seq = Arc::new(AtomicU64::new(1));
        let shutdown = CancellationToken::new();

        {
            let state = Arc::clone(&state);
            let token_seq = Arc::clone(&token_seq);
            let shutdown = shutdown.clone();
            let rt = runtime.clone();
            runtime.spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => break,
                        accepted = http_listener.accept() => {
                            let Ok((stream, _)) = accepted else {
                                break;
                            };
                            let state = Arc::clone(&state);
                            let token_seq = Arc::clone(&token_seq);
                            rt.spawn(async move {
                                let io = TokioIo::new(stream);
                                let _ = http1::Builder::new()
                                    .serve_connection(
                                        io,
                                        service_fn(move |req: Request<Incoming>| {
                                            let state = Arc::clone(&state);
                                            let token_seq = Arc::clone(&token_seq);
                                            async move {
                                                Ok::<_, Infallible>(
                                                    handle_http(req, state, token_seq).await,
                                                )
                                            }
                                        }),
                                    )
                                    .await;
                            });
                        }
                    }
                }
            });
        }

        {
            let state = Arc::clone(&state);
            let push_tx = push_tx.clone();
            let auto_pong_tx = auto_pong_tx.clone();
            let ws_connections = Arc::clone(&ws_connections);
            let shutdown = shutdown.clone();
            let rt = runtime.clone();
            runtime.spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => break,
                        accepted = ws_listener.accept() => {
                            let Ok((stream, _)) = accepted else {
                                break;
                            };
                            let state = Arc::clone(&state);
                            let push_tx = push_tx.clone();
                            let auto_pong_tx = auto_pong_tx.clone();
                            let ws_connections = Arc::clone(&ws_connections);
                            let shutdown = shutdown.clone();
                            let inner_rt = rt.clone();
                            rt.spawn(async move {
                                let io = TokioIo::new(stream);
                                let _ = http1::Builder::new()
                                    .serve_connection(
                                        io,
                                        service_fn(move |mut req: Request<Incoming>| {
                                            let state = Arc::clone(&state);
                                            let push_tx = push_tx.clone();
                                            let auto_pong_tx = auto_pong_tx.clone();
                                            let ws_connections = Arc::clone(&ws_connections);
                                            let shutdown = shutdown.clone();
                                            let inner_rt = inner_rt.clone();
                                            async move {
                                                let reject = {
                                                    let mut st = state.lock();
                                                    st.ws_handshakes.push(req.headers().clone());
                                                    if st.ws_reject_connect_count > 0 {
                                                        st.ws_reject_connect_count -= 1;
                                                        true
                                                    } else {
                                                        false
                                                    }
                                                };
                                                if reject {
                                                    return Ok::<_, hyper::Error>(
                                                        Response::builder()
                                                            .status(StatusCode::SERVICE_UNAVAILABLE)
                                                            .body(BytesBody::empty())
                                                            .expect("valid 503"),
                                                    );
                                                }
                                                let (resp, fut) = WebSocket::upgrade(&mut req)
                                                    .expect("valid ws upgrade");
                                                ws_connections.fetch_add(1, Ordering::AcqRel);
                                                let push_rx = push_tx.subscribe();
                                                let auto_pong_rx = auto_pong_tx.subscribe();
                                                inner_rt.spawn(async move {
                                                    if let Ok(ws) = fut.await {
                                                        serve_ws_connection(
                                                            ws,
                                                            state,
                                                            push_rx,
                                                            auto_pong_rx,
                                                            shutdown,
                                                        )
                                                        .await;
                                                    }
                                                });
                                                Ok(resp.map(|_| BytesBody::empty()))
                                            }
                                        }),
                                    )
                                    .with_upgrades()
                                    .await;
                            });
                        }
                    }
                }
            });
        }

        Self {
            http_addr,
            ws_addr,
            state,
            push_tx,
            auto_pong_tx,
            ws_connections,
            shutdown,
        }
    }

    pub fn endpoints(&self) -> KytrixEndpoints {
        KytrixEndpoints {
            account_origin: Url::parse(&format!("http://{}", self.http_addr))
                .expect("valid fake account origin"),
            api_resource: Url::parse(&format!("http://{}/", self.http_addr))
                .expect("valid fake api resource"),
            ws_url: Url::parse(&format!("ws://{}/ws", self.ws_addr)).expect("valid fake ws url"),
        }
    }

    pub fn http_base_url(&self) -> SmolStr {
        format_smolstr!("http://{}", self.http_addr)
    }

    pub fn state(&self) -> &Arc<Mutex<FakeServerState>> {
        &self.state
    }

    pub fn ws_connection_count(&self) -> usize {
        self.ws_connections.load(Ordering::Acquire)
    }

    pub fn push_server_message(&self, msg: proto::ServerMessage) {
        let _ = self.push_tx.send(ServerPush::Proto(msg));
    }

    pub fn push_raw_binary(&self, bytes: Bytes) {
        let _ = self.push_tx.send(ServerPush::RawBinary(bytes));
    }

    pub fn push_text(&self, text: impl Into<String>) {
        let _ = self.push_tx.send(ServerPush::Text(text.into()));
    }

    pub fn push_ping(&self, payload: Bytes) {
        let _ = self.push_tx.send(ServerPush::Ping(payload));
    }

    pub fn push_pong(&self, payload: Bytes) {
        let _ = self.push_tx.send(ServerPush::Pong(payload));
    }

    pub fn push_continuation(&self, payload: Bytes) {
        let _ = self.push_tx.send(ServerPush::Continuation(payload));
    }

    pub fn set_ws_auto_echo_pong(&self, enabled: bool) {
        let _ = self.auto_pong_tx.send_replace(enabled);
    }

    pub fn close_ws_connections(&self) {
        let _ = self.push_tx.send(ServerPush::Close);
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }
}

impl Drop for FakeKytrixServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn collect_body(mut incoming: Incoming) -> Bytes {
    let mut buf = BytesMut::new();
    while let Some(Ok(frame)) = poll_fn(|cx| Pin::new(&mut incoming).poll_frame(cx)).await {
        if let Ok(data) = frame.into_data() {
            buf.extend_from_slice(&data);
        }
    }
    buf.freeze()
}

async fn handle_http(
    req: Request<Incoming>,
    state: Arc<Mutex<FakeServerState>>,
    token_seq: Arc<AtomicU64>,
) -> Response<BytesBody> {
    let path = SmolStr::new(req.uri().path());
    let headers = req.headers().clone();
    let body = collect_body(req.into_body()).await;
    let recorded = RecordedHttpRequest {
        path: path.clone(),
        headers,
        body,
    };

    let reply = match path.as_str() {
        "/oauth/token" => {
            let mut st = state.lock();
            st.token_requests.push(recorded);
            if let Some(scripted) = st.token_responses.pop_front() {
                scripted
            } else {
                let seq = token_seq.fetch_add(1, Ordering::Relaxed);
                let payload = DefaultTokenPayload {
                    access_token: format!("access_tok_{seq}"),
                    token_type: "DPoP",
                    expires_in: st.default_expires_in,
                    refresh_token: format!("refresh_tok_{seq}"),
                    scope: "realtime",
                    kytrix_user_id: st.default_user_id.as_str(),
                    kytrix_wallet_kind: st.default_wallet_kind,
                    kytrix_wallet_address: st.default_wallet_address.as_str(),
                    kytrix_plan_code: st.default_plan,
                };
                let json = serde_json::to_vec(&payload).expect("valid token json");
                FakeHttpReply::ok_json(json)
            }
        }
        "/oauth/revoke" => {
            let mut st = state.lock();
            st.revoke_requests.push(recorded);
            FakeHttpReply::status_body(StatusCode::OK, Bytes::new())
        }
        "/v1/account/dashboard-handoff" => {
            let mut st = state.lock();
            st.handoff_requests.push(recorded);
            if let Some(scripted) = st.handoff_responses.pop_front() {
                scripted
            } else {
                let payload = DefaultHandoffPayload {
                    code: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef0123456789_",
                };
                let json = serde_json::to_vec(&payload).expect("valid handoff json");
                FakeHttpReply::ok_json(json)
            }
        }
        other => {
            let st = state.lock();
            st.media_routes
                .get(other)
                .cloned()
                .unwrap_or_else(|| FakeHttpReply::status_body(StatusCode::NOT_FOUND, Bytes::new()))
        }
    };

    if !reply.delay.is_zero() {
        tokio::time::sleep(reply.delay).await;
    }

    let mut builder = Response::builder().status(reply.status);
    for (k, v) in reply.headers {
        builder = builder.header(k, v);
    }
    builder
        .body(BytesBody::new(reply.body))
        .expect("valid fake http response")
}

async fn serve_ws_connection(
    ws: yawc::HttpWebSocket,
    state: Arc<Mutex<FakeServerState>>,
    mut push_rx: broadcast::Receiver<ServerPush>,
    mut auto_pong_rx: watch::Receiver<bool>,
    shutdown: CancellationToken,
) {
    let initial_state = state.lock().ws_send_session_state_on_connect.clone();

    let mut stream = ws.into_streaming();
    if let Some(ss) = initial_state {
        let msg = proto::ServerMessage {
            message: Some(proto::server_message::Message::SessionState(ss)),
        };
        let _ = stream.send(Frame::binary(msg.encode_to_vec())).await;
    }

    loop {
        let reading_enabled = *auto_pong_rx.borrow();
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            _ = auto_pong_rx.changed() => {
                let _ = auto_pong_rx.borrow_and_update();
            }
            pushed = push_rx.recv() => {
                match pushed {
                    Ok(ServerPush::Proto(msg)) => {
                        if stream.send(Frame::binary(msg.encode_to_vec())).await.is_err() {
                            break;
                        }
                    }
                    Ok(ServerPush::RawBinary(bytes)) => {
                        if stream.send(Frame::binary(bytes)).await.is_err() {
                            break;
                        }
                    }
                    Ok(ServerPush::Text(text)) => {
                        if stream.send(Frame::text(text)).await.is_err() {
                            break;
                        }
                    }
                    Ok(ServerPush::Ping(payload)) => {
                        if stream.send(Frame::ping(payload)).await.is_err() {
                            break;
                        }
                    }
                    Ok(ServerPush::Pong(payload)) => {
                        if stream.send(Frame::pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Ok(ServerPush::Continuation(payload)) => {
                        if stream.send(Frame::continuation(payload)).await.is_err() {
                            break;
                        }
                    }
                    Ok(ServerPush::Close) => {
                        let _ = stream.send(Frame::close(CloseCode::Normal, [])).await;
                        break;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            next = stream.next(), if reading_enabled => {
                let Some(frame) = next else {
                    break;
                };
                match frame.opcode() {
                    OpCode::Ping => {}
                    OpCode::Pong => {}
                    OpCode::Close => {
                        let _ = stream.send(Frame::close(CloseCode::Normal, [])).await;
                        break;
                    }
                    OpCode::Binary => {
                        let Ok(req) = proto::Request::decode(frame.into_payload().as_ref()) else {
                            break;
                        };
                        let id = req.id;
                        let handler = {
                            let mut st = state.lock();
                            st.ws_requests.push(req.clone());
                            st.ws_handler.clone()
                        };
                        let action = match handler {
                            Some(h) => h(req),
                            None => default_ws_action(req),
                        };
                        match action {
                            WsAction::Reply(payload) => {
                                let msg = proto::ServerMessage {
                                    message: Some(proto::server_message::Message::Response(
                                        proto::Response {
                                            id,
                                            response: Some(payload),
                                        },
                                    )),
                                };
                                if stream.send(Frame::binary(msg.encode_to_vec())).await.is_err() {
                                    break;
                                }
                            }
                            WsAction::Ignore => {}
                            WsAction::Close => {
                                let _ = stream.send(Frame::close(CloseCode::Normal, [])).await;
                                break;
                            }
                            WsAction::RawBinary(bytes) => {
                                if stream.send(Frame::binary(bytes)).await.is_err() {
                                    break;
                                }
                            }
                            WsAction::Text(text) => {
                                if stream.send(Frame::text(text)).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    OpCode::Text | OpCode::Continuation => {}
                }
            }
        }
    }
}

pub fn default_ws_action(req: proto::Request) -> WsAction {
    let Some(inner) = req.request else {
        return WsAction::Reply(proto::response::Response::Error(proto::ErrorResponse {
            code: proto::ErrorCode::InvalidRequest as i32,
        }));
    };
    let payload = match inner {
        proto::request::Request::SetSubscriptionsRequest(sub) => {
            proto::response::Response::SetSubscriptionsResponse(proto::SetSubscriptionsResponse {
                topics: sub.topics,
            })
        }
        proto::request::Request::ReauthenticateRequest(_) => {
            proto::response::Response::ReauthenticateResponse(proto::ReauthenticateResponse {})
        }
        proto::request::Request::GetCryptocurrencyEtfRequest(_) => {
            proto::response::Response::GetCryptocurrencyEtfResponse(
                proto::GetCryptocurrencyEtfResponse {
                    cryptocurrency_etf: Some(proto::types::v1::CryptocurrencyEtf {
                        btc: [(
                            "2026-01-01".to_owned(),
                            proto::types::v1::cryptocurrency_etf::Btc {
                                ibit: "10.5".to_owned(),
                                ..Default::default()
                            },
                        )]
                        .into_iter()
                        .collect(),
                        eth: Default::default(),
                        sol: Default::default(),
                        hype: Default::default(),
                        timestamp: 1_700_000_000_000,
                    }),
                },
            )
        }
        proto::request::Request::GetFinancialIndicesRequest(_) => {
            proto::response::Response::GetFinancialIndicesResponse(
                proto::GetFinancialIndicesResponse {
                    indices: Some(proto::types::v1::FinancialIndices {
                        categories: vec![proto::types::v1::FinancialIndexCategory {
                            code: "us".to_owned(),
                            name: Some(proto::types::v1::FinancialIndexLocalizedName {
                                en: "US".to_owned(),
                                zh: "美国".to_owned(),
                            }),
                        }],
                        indices: vec![proto::types::v1::FinancialIndexDefinition {
                            code: "SPX".to_owned(),
                            category: "us".to_owned(),
                            name: Some(proto::types::v1::FinancialIndexLocalizedName {
                                en: "S&P 500".to_owned(),
                                zh: "标普500".to_owned(),
                            }),
                            request_code: "SPX".to_owned(),
                        }],
                    }),
                },
            )
        }
        proto::request::Request::GetFinancialCalendarRequest(_) => {
            proto::response::Response::GetFinancialCalendar(proto::GetFinancialCalendarResponse {
                financial_calendar: Some(proto::types::v1::FinancialCalendar {
                    events: vec![proto::types::v1::FinancialCalendarEvent {
                        year: 2026,
                        month: 5,
                        day: 1,
                        seconds_of_day: Some(45_000),
                        country_code: "US".to_owned(),
                        name: "CPI".to_owned(),
                        importance: proto::types::v1::FinancialCalendarEventImportance::High as i32,
                        reference: Some("Apr".to_owned()),
                    }],
                    timestamp: 1_700_000_000_000,
                }),
            })
        }
        proto::request::Request::GetCoinMarketCapFearAndGreedIndexRequest(_) => {
            proto::response::Response::GetCoinMarketCapFearAndGreedIndex(
                proto::GetCoinMarketCapFearAndGreedIndexResponse {
                    coin_market_cap_fear_and_greed_index: Some(
                        proto::types::v1::CoinMarketCapFearAndGreedIndex {
                            current: 65,
                            yesterday: Some(
                                proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                                    date: "2026-04-30".to_owned(),
                                    score: 60,
                                },
                            ),
                            last_week: None,
                            last_month: None,
                            last_year: None,
                            yearly_high: None,
                            yearly_low: None,
                            timestamp: 1_700_000_000_000,
                        },
                    ),
                },
            )
        }
        proto::request::Request::GetPentagonPizzaIndexRequest(_) => {
            proto::response::Response::GetPentagonPizzaIndex(proto::GetPentagonPizzaIndexResponse {
                pentagon_pizza_index: Some(proto::types::v1::PentagonPizzaIndex {
                    defcon_level: 3,
                    observed_at: 1_700_000_000_000,
                    timestamp: 1_700_000_001_000,
                }),
            })
        }
        proto::request::Request::GetEthereumWalletSelectionsRequest(_) => {
            proto::response::Response::GetEthereumWalletSelectionsResponse(
                proto::GetEthereumWalletSelectionsResponse {
                    selections: vec![proto::types::v1::EthereumWalletSelection {
                        address: "0x0123456789abcdef0123456789abcdef01234567".to_owned(),
                        created_at: 1_700_000_000_000,
                    }],
                    ethereum_wallet_monitor_address_limit: 50,
                },
            )
        }
        proto::request::Request::AddEthereumWalletSelectionRequest(r) => {
            proto::response::Response::AddEthereumWalletSelectionResponse(
                proto::AddEthereumWalletSelectionResponse {
                    selection: Some(proto::types::v1::EthereumWalletSelection {
                        address: r.address,
                        created_at: 1_700_000_000_000,
                    }),
                },
            )
        }
        proto::request::Request::RemoveEthereumWalletSelectionRequest(_) => {
            proto::response::Response::RemoveEthereumWalletSelectionResponse(
                proto::RemoveEthereumWalletSelectionResponse {},
            )
        }
        proto::request::Request::GetSolanaWalletSelectionsRequest(_) => {
            proto::response::Response::GetSolanaWalletSelectionsResponse(
                proto::GetSolanaWalletSelectionsResponse {
                    selections: vec![proto::types::v1::SolanaWalletSelection {
                        address: data_core::SolanaAddress::from_bytes([7u8; 32])
                            .to_base58()
                            .to_string(),
                        created_at: 1_700_000_000_000,
                    }],
                    solana_wallet_monitor_address_limit: 50,
                },
            )
        }
        proto::request::Request::AddSolanaWalletSelectionRequest(r) => {
            proto::response::Response::AddSolanaWalletSelectionResponse(
                proto::AddSolanaWalletSelectionResponse {
                    selection: Some(proto::types::v1::SolanaWalletSelection {
                        address: r.address,
                        created_at: 1_700_000_000_000,
                    }),
                },
            )
        }
        proto::request::Request::RemoveSolanaWalletSelectionRequest(_) => {
            proto::response::Response::RemoveSolanaWalletSelectionResponse(
                proto::RemoveSolanaWalletSelectionResponse {},
            )
        }
        proto::request::Request::SearchXUserRequest(r) => {
            proto::response::Response::SearchXUserResponse(proto::SearchXUserResponse {
                profiles: vec![proto::types::v1::XUserProfile {
                    x_user_id: "1001".to_owned(),
                    username: r.query,
                    display_name: "Alice".to_owned(),
                    avatar_url: "https://pbs.twimg.com/profile_images/1.jpg".to_owned(),
                    verified: true,
                    revision: 1,
                    description: "bio".to_owned(),
                    followers_count: 100,
                    following_count: 10,
                    protected: false,
                }],
            })
        }
        proto::request::Request::GetXUserSelectionsRequest(_) => {
            proto::response::Response::GetXUserSelectionsResponse(
                proto::GetXUserSelectionsResponse {
                    selections: vec![proto::types::v1::XUserSelection {
                        x_user_id: "1001".to_owned(),
                        selection_status: proto::types::v1::XUserSelectionStatus::Active as i32,
                        created_at: 1_700_000_000_000,
                        updated_at: 1_700_000_001_000,
                        profile: Some(proto::types::v1::XUserProfile {
                            x_user_id: "1001".to_owned(),
                            username: "alice".to_owned(),
                            display_name: "Alice".to_owned(),
                            avatar_url: "https://pbs.twimg.com/a.jpg".to_owned(),
                            verified: true,
                            revision: 2,
                            description: "desc".to_owned(),
                            followers_count: 42,
                            following_count: 7,
                            protected: false,
                        }),
                    }],
                    x_account_limit: 20,
                },
            )
        }
        proto::request::Request::AddXUserSelectionRequest(r) => {
            proto::response::Response::AddXUserSelectionResponse(proto::AddXUserSelectionResponse {
                selection: Some(proto::types::v1::XUserSelection {
                    x_user_id: "1001".to_owned(),
                    selection_status: proto::types::v1::XUserSelectionStatus::Active as i32,
                    created_at: 1_700_000_000_000,
                    updated_at: 1_700_000_000_000,
                    profile: Some(proto::types::v1::XUserProfile {
                        x_user_id: "1001".to_owned(),
                        username: r.username,
                        display_name: "Alice".to_owned(),
                        avatar_url: String::new(),
                        verified: false,
                        revision: 1,
                        description: String::new(),
                        followers_count: 0,
                        following_count: 0,
                        protected: false,
                    }),
                }),
            })
        }
        proto::request::Request::RemoveXUserSelectionRequest(_) => {
            proto::response::Response::RemoveXUserSelectionResponse(
                proto::RemoveXUserSelectionResponse {},
            )
        }
        proto::request::Request::GetXPostsRequest(_) => {
            proto::response::Response::GetXPostsResponse(proto::GetXPostsResponse {
                posts: Some(proto::types::v1::XPosts {
                    posts: vec![proto::types::v1::XPost {
                        post_id: "9001".to_owned(),
                        timestamp: 1_700_000_000,
                        text_segments: vec![proto::types::v1::XPostTextSegment {
                            text: "hello".to_owned(),
                            url: None,
                        }],
                        reference: None,
                        x_user_id: "1001".to_owned(),
                        media: Vec::new(),
                    }],
                    profiles: vec![proto::types::v1::XUserProfile {
                        x_user_id: "1001".to_owned(),
                        username: "alice".to_owned(),
                        display_name: "Alice".to_owned(),
                        avatar_url: String::new(),
                        verified: true,
                        revision: 1,
                        description: String::new(),
                        followers_count: 10,
                        following_count: 5,
                        protected: false,
                    }],
                }),
            })
        }
    };
    WsAction::Reply(payload)
}
