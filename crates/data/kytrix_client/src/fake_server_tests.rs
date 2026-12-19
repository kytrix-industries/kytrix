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
use http::{HeaderName, HeaderValue, Request, Response, StatusCode};
use hyper::{
    body::{Body, Frame as HyperFrame, Incoming, SizeHint},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use kytrix_model::session::{LinkedIdentity, OAuthProvider, PlanCode};
use parking_lot::Mutex;
use serde::Serialize;
use smol_str::{SmolStr, format_smolstr};
use tokio::{net::TcpListener, runtime::Handle, sync::broadcast};
use tokio_util::sync::CancellationToken;
use url::Url;
use yawc::{
    WebSocket,
    close::CloseCode,
    frame::{Frame, OpCode},
};

use crate::{
    endpoints::KytrixEndpoints,
    wire::{
        codec::{decode_client_frame_with, encode_server_frame_into},
        schema::{self as wire, WS_SUBPROTOCOL_V1},
    },
};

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
pub enum ServerPush {
    Wire(wire::ServerFrame),
    RawBinary(Bytes),
    Text(String),
    Close,
}

pub enum WsAction {
    Reply(Result<wire::ResponsePayload, wire::ErrorCode>),
    Ignore,
}

pub type WsHandler = Arc<dyn Fn(wire::ClientFrame) -> WsAction + Send + Sync>;

#[derive(Clone, Debug)]
pub struct RecordedHttpRequest {
    pub dpop: Option<String>,
    pub authorization: Option<String>,
    pub body: Bytes,
}

pub struct FakeServerState {
    pub default_user_id: SmolStr,
    pub default_display_name: SmolStr,
    pub default_plan: PlanCode,
    pub default_identities: Vec<LinkedIdentity>,
    pub default_expires_in: u64,
    pub token_responses: VecDeque<FakeHttpReply>,
    pub handoff_responses: VecDeque<FakeHttpReply>,
    pub media_routes: AHashMap<SmolStr, FakeHttpReply>,
    pub revoke_requests: Vec<SmolStr>,
    pub token_requests: Vec<RecordedHttpRequest>,
    pub handoff_requests: Vec<RecordedHttpRequest>,
    pub ws_reject_connect_count: usize,
    pub ws_subprotocols: Vec<Option<String>>,
    pub ws_send_session_state_on_connect: Option<wire::SessionState>,
    pub ws_handler: Option<WsHandler>,
}

impl Default for FakeServerState {
    fn default() -> Self {
        Self {
            default_user_id: SmolStr::new_static("11111111-2222-3333-4444-555555555555"),
            default_display_name: SmolStr::new_static("Alice"),
            default_plan: PlanCode::Pro,
            default_identities: vec![LinkedIdentity {
                provider: OAuthProvider::GitHub,
                display_handle: Some(SmolStr::new_static("alice")),
            }],
            default_expires_in: 600,
            token_responses: VecDeque::new(),
            handoff_responses: VecDeque::new(),
            media_routes: AHashMap::new(),
            revoke_requests: Vec::new(),
            token_requests: Vec::new(),
            handoff_requests: Vec::new(),
            ws_reject_connect_count: 0,
            ws_subprotocols: Vec::new(),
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
    kytrix_display_name: &'a str,
    kytrix_plan_code: PlanCode,
    kytrix_identities: Vec<LinkedIdentity>,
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
                                            let ws_connections = Arc::clone(&ws_connections);
                                            let shutdown = shutdown.clone();
                                            let inner_rt = inner_rt.clone();
                                            async move {
                                                let subprotocol = req
                                                    .headers()
                                                    .get("sec-websocket-protocol")
                                                    .and_then(|v| v.to_str().ok())
                                                    .map(str::to_owned);
                                                let has_v1 = subprotocol
                                                    .as_deref()
                                                    .is_some_and(|raw| {
                                                        raw.split(',').any(|p| p.trim() == WS_SUBPROTOCOL_V1)
                                                    });
                                                let reject = {
                                                    let mut st = state.lock();
                                                    st.ws_subprotocols.push(subprotocol);
                                                    if st.ws_reject_connect_count > 0 {
                                                        st.ws_reject_connect_count -= 1;
                                                        true
                                                    } else {
                                                        false
                                                    }
                                                };
                                                if !has_v1 {
                                                    return Ok::<_, hyper::Error>(
                                                        Response::builder()
                                                            .status(StatusCode::BAD_REQUEST)
                                                            .body(BytesBody::empty())
                                                            .expect("valid 400"),
                                                    );
                                                }
                                                if reject {
                                                    return Ok::<_, hyper::Error>(
                                                        Response::builder()
                                                            .status(StatusCode::SERVICE_UNAVAILABLE)
                                                            .body(BytesBody::empty())
                                                            .expect("valid 503"),
                                                    );
                                                }
                                                let (mut resp, fut) = WebSocket::upgrade(&mut req)
                                                    .expect("valid ws upgrade");
                                                resp.headers_mut().insert(
                                                    HeaderName::from_static("sec-websocket-protocol"),
                                                    HeaderValue::from_static(WS_SUBPROTOCOL_V1),
                                                );
                                                ws_connections.fetch_add(1, Ordering::AcqRel);
                                                let push_rx = push_tx.subscribe();
                                                inner_rt.spawn(async move {
                                                    if let Ok(ws) = fut.await {
                                                        serve_ws_connection(
                                                            ws,
                                                            state,
                                                            push_rx,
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
            ws_connections,
            shutdown,
        }
    }

    pub fn endpoints(&self) -> KytrixEndpoints {
        KytrixEndpoints {
            account_origin: Url::parse(&format!("http://{}", self.http_addr))
                .expect("valid fake account origin"),
            api_origin: Url::parse(&format!("http://{}", self.http_addr))
                .expect("valid fake api origin"),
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

    pub fn push_server_frame(&self, frame: wire::ServerFrame) {
        let _ = self.push_tx.send(ServerPush::Wire(frame));
    }

    pub fn push_raw_binary(&self, bytes: Bytes) {
        let _ = self.push_tx.send(ServerPush::RawBinary(bytes));
    }

    pub fn push_text(&self, text: impl Into<String>) {
        let _ = self.push_tx.send(ServerPush::Text(text.into()));
    }

    pub fn close_ws_connections(&self) {
        let _ = self.push_tx.send(ServerPush::Close);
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
    let dpop = req
        .headers()
        .get("dpop")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let authorization = req
        .headers()
        .get(http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = collect_body(req.into_body()).await;

    let reply = match path.as_str() {
        "/oauth/token" => {
            let mut st = state.lock();
            st.token_requests.push(RecordedHttpRequest {
                dpop,
                authorization,
                body,
            });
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
                    kytrix_display_name: st.default_display_name.as_str(),
                    kytrix_plan_code: st.default_plan,
                    kytrix_identities: st.default_identities.clone(),
                };
                let json = serde_json::to_vec(&payload).expect("valid token json");
                FakeHttpReply::ok_json(json)
            }
        }
        "/oauth/revoke" => {
            let mut st = state.lock();
            st.revoke_requests.push(path);
            FakeHttpReply::status_body(StatusCode::OK, Bytes::new())
        }
        "/v1/account/dashboard-handoff" => {
            let mut st = state.lock();
            st.handoff_requests.push(RecordedHttpRequest {
                dpop,
                authorization,
                body,
            });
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
    shutdown: CancellationToken,
) {
    let mut wire_buf = bitcode::Buffer::new();
    let initial_state = state.lock().ws_send_session_state_on_connect.clone();

    let mut stream = ws.into_streaming();
    if let Some(ss) = initial_state {
        let bytes = encode_server_frame_into(&wire::ServerFrame::SessionState(ss), &mut wire_buf);
        let _ = stream.send(Frame::binary(bytes)).await;
    }

    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            pushed = push_rx.recv() => {
                match pushed {
                    Ok(ServerPush::Wire(frame)) => {
                        let bytes = encode_server_frame_into(&frame, &mut wire_buf);
                        if stream.send(Frame::binary(bytes)).await.is_err() {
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
                    Ok(ServerPush::Close) => {
                        let _ = stream.send(Frame::close(CloseCode::Normal, [])).await;
                        break;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            next = stream.next() => {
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
                        let Ok(req) = decode_client_frame_with(frame.into_payload().as_ref(), &mut wire_buf) else {
                            break;
                        };
                        let id = req.id;
                        let handler = state.lock().ws_handler.clone();
                        let action = match handler {
                            Some(h) => h(req),
                            None => default_ws_action(req),
                        };
                        match action {
                            WsAction::Reply(result) => {
                                let bytes = encode_server_frame_into(
                                    &wire::ServerFrame::Response { id, result },
                                    &mut wire_buf,
                                );
                                if stream.send(Frame::binary(bytes)).await.is_err() {
                                    break;
                                }
                            }
                            WsAction::Ignore => {}
                        }
                    }
                    OpCode::Text | OpCode::Continuation => {}
                }
            }
        }
    }
}

pub fn default_ws_action(req: wire::ClientFrame) -> WsAction {
    let payload = match req.request {
        wire::ClientRequest::SetSubscriptions { topics } => {
            Ok(wire::ResponsePayload::SubscriptionsAck {
                accepted: topics,
                rejected: Vec::new(),
            })
        }
        wire::ClientRequest::Reauthenticate { .. } => Ok(wire::ResponsePayload::Ack),
        wire::ClientRequest::ListWalletSelections { chain } => {
            let addr = match chain {
                wire::WalletChain::Ethereum => {
                    "0x0123456789abcdef0123456789abcdef01234567".to_owned()
                }
                wire::WalletChain::Solana => {
                    data_core::address::SolanaAddress::from_bytes([7u8; 32])
                        .to_base58()
                        .to_string()
                }
            };
            Ok(wire::ResponsePayload::WalletSelections(vec![
                wire::WalletSelection {
                    address: addr,
                    created_at_ms: 1_700_000_000_000,
                },
            ]))
        }
        wire::ClientRequest::AddWalletSelection { address, .. } => {
            Ok(wire::ResponsePayload::WalletSelections(vec![
                wire::WalletSelection {
                    address,
                    created_at_ms: 1_700_000_000_000,
                },
            ]))
        }
        wire::ClientRequest::RemoveWalletSelection { .. } => {
            Ok(wire::ResponsePayload::WalletSelections(Vec::new()))
        }
        wire::ClientRequest::SearchXUsers { query } => {
            Ok(wire::ResponsePayload::XUsers(vec![wire::XUserProfile {
                x_user_id: 1001,
                username: query,
                display_name: "Alice".to_owned(),
                avatar_url: "https://pbs.twimg.com/profile_images/1.jpg".to_owned(),
                verified: true,
                revision: 1,
                description: "bio".to_owned(),
                followers_count: 100,
                following_count: 10,
                protected: false,
            }]))
        }
        wire::ClientRequest::ListXSelections => {
            Ok(wire::ResponsePayload::XSelections(vec![wire::XSelection {
                x_user_id: 1001,
                status: wire::XSelectionStatus::Active,
                created_at_ms: 1_700_000_000_000,
                updated_at_ms: 1_700_000_001_000,
                profile: Some(wire::XUserProfile {
                    x_user_id: 1001,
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
            }]))
        }
        wire::ClientRequest::AddXSelection { x_user_id } => {
            Ok(wire::ResponsePayload::XSelections(vec![wire::XSelection {
                x_user_id,
                status: wire::XSelectionStatus::Active,
                created_at_ms: 1_700_000_000_000,
                updated_at_ms: 1_700_000_000_000,
                profile: Some(wire::XUserProfile {
                    x_user_id,
                    username: "alice".to_owned(),
                    display_name: "Alice".to_owned(),
                    avatar_url: String::new(),
                    verified: false,
                    revision: 1,
                    description: String::new(),
                    followers_count: 0,
                    following_count: 0,
                    protected: false,
                }),
            }]))
        }
        wire::ClientRequest::RemoveXSelection { .. } => {
            Ok(wire::ResponsePayload::XSelections(Vec::new()))
        }
        wire::ClientRequest::GetXPosts { .. } => {
            Ok(wire::ResponsePayload::XPosts(wire::XPostsBatch {
                posts: vec![wire::XPost {
                    content: wire::XPostContent {
                        post_id: 9001,
                        timestamp_ms: 1_700_000_000_000,
                        x_user_id: 1001,
                        text_segments: vec![wire::XTextSegment {
                            text: "hello".to_owned(),
                            url: None,
                        }],
                        media: Vec::new(),
                    },
                    reference: None,
                }],
                profiles: vec![wire::XUserProfile {
                    x_user_id: 1001,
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
            }))
        }
    };
    WsAction::Reply(payload)
}
