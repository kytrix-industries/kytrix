use std::{sync::Arc, time::Duration};

use bytes::Bytes;
use config::secret::{SecretKey, SecretStore};
use data_core::download::BoxFuture;
use http::{
    HeaderMap, HeaderName, HeaderValue, Method, StatusCode,
    header::{AUTHORIZATION, CONTENT_TYPE},
};
use kytrix_model::{
    error::KytrixError,
    ports::{KytrixAuthService, LoginCompletion},
    session::{AccountIdentity, AuthSessionState, LinkedIdentity, LoginFlowStarted, PlanCode},
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    runtime::Handle,
    sync::{Mutex, oneshot, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
    hub::TransportHub,
};
use url::form_urlencoded;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    auth::{
        dpop::{B64URL_32_LEN, DpopKey, PkceChallenge, unix_now_secs},
        loopback::{DEFAULT_ATTEMPT_TTL, DEFAULT_CONN_READ_TIMEOUT, LoopbackCallbackServer},
    },
    endpoints::{CLIENT_ID, KytrixEndpoints, ROUTE_KEY_KYTRIX, SCOPE},
    wire::schema::{MAX_DISPLAY_HANDLE_LEN, MAX_DISPLAY_NAME_LEN, MAX_LINKED_IDENTITIES},
};

pub const MAX_OAUTH_BODY_BYTES: usize = 16_384;
pub const MAX_OAUTH_SECRET_BYTES: usize = 2_560;
pub const DEFAULT_EARLY_REFRESH_SECS: u64 = 30;
pub const WS_RENEWAL_EARLY_REFRESH_SECS: u64 = 90;

pub type ClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;

#[derive(Serialize, Deserialize)]
#[serde(tag = "state")]
enum PersistedAuthRecord {
    #[serde(rename = "active")]
    Active {
        user_id: SmolStr,
        #[serde(with = "super::zeroizing_string")]
        refresh_token: Zeroizing<String>,
        #[serde(with = "super::zeroizing_string")]
        private_key: Zeroizing<String>,
    },
    #[serde(rename = "refresh_outcome_unknown")]
    RefreshOutcomeUnknown,
    #[serde(rename = "invalidated")]
    Invalidated,
}

#[derive(Deserialize)]
struct TokenResponseDto {
    #[serde(with = "super::zeroizing_string")]
    access_token: Zeroizing<String>,
    token_type: SmolStr,
    expires_in: u64,
    #[serde(with = "super::zeroizing_string")]
    refresh_token: Zeroizing<String>,
    scope: SmolStr,
    kytrix_user_id: SmolStr,
    kytrix_display_name: SmolStr,
    kytrix_plan_code: PlanCode,
    kytrix_identities: Vec<LinkedIdentity>,
}

#[derive(Deserialize)]
struct ApiErrorEnvelope {
    error: ApiErrorDetail,
}

#[derive(Deserialize)]
struct ApiErrorDetail {
    code: SmolStr,
    #[serde(default)]
    message: SmolStr,
}

#[derive(Deserialize)]
struct DashboardHandoffResponseDto {
    code: SmolStr,
}

struct ValidatedToken {
    access_token: Zeroizing<String>,
    expires_in: u64,
    refresh_token: Zeroizing<String>,
    identity: AccountIdentity,
}

struct CachedAccessToken {
    access_token: Zeroizing<String>,
    expires_at_secs: i64,
}

struct ActiveCredentials {
    user_id: SmolStr,
    refresh_token: Zeroizing<String>,
    dpop_key: DpopKey,
    access: Option<CachedAccessToken>,
}

enum InnerState {
    SignedOut,
    Active(Box<ActiveCredentials>),
    RefreshOutcomeUnknown,
    Invalidated,
}

struct AuthShared {
    endpoints: KytrixEndpoints,
    transport: Arc<TransportHub>,
    secrets: Arc<dyn SecretStore>,
    runtime: Handle,
    clock: ClockFn,
    attempt_ttl: Duration,
    conn_read_timeout: Duration,
    bind_addr: SmolStr,
    state: RwLock<InnerState>,
    session_tx: watch::Sender<AuthSessionState>,
    refresh_gate: Mutex<()>,
    pending_login: parking_lot::Mutex<Option<CancellationToken>>,
}

#[derive(Clone)]
pub struct AuthClient {
    shared: Arc<AuthShared>,
}

impl AuthClient {
    pub fn new(
        endpoints: KytrixEndpoints,
        transport: Arc<TransportHub>,
        secrets: Arc<dyn SecretStore>,
        runtime: Handle,
    ) -> Self {
        let (session_tx, _) = watch::channel(AuthSessionState::SignedOut);
        Self {
            shared: Arc::new(AuthShared {
                endpoints,
                transport,
                secrets,
                runtime,
                clock: Arc::new(unix_now_secs),
                attempt_ttl: DEFAULT_ATTEMPT_TTL,
                conn_read_timeout: DEFAULT_CONN_READ_TIMEOUT,
                bind_addr: SmolStr::new_static("127.0.0.1:0"),
                state: RwLock::new(InnerState::SignedOut),
                session_tx,
                refresh_gate: Mutex::new(()),
                pending_login: parking_lot::Mutex::new(None),
            }),
        }
    }

    pub fn with_clock(mut self, clock: ClockFn) -> Self {
        let shared = Arc::get_mut(&mut self.shared).expect("unique auth client during setup");
        shared.clock = clock;
        self
    }

    pub fn with_loopback_timeouts(
        mut self,
        attempt_ttl: Duration,
        conn_read_timeout: Duration,
    ) -> Self {
        let shared = Arc::get_mut(&mut self.shared).expect("unique auth client during setup");
        shared.attempt_ttl = attempt_ttl;
        shared.conn_read_timeout = conn_read_timeout;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_bind_addr(mut self, addr: impl Into<SmolStr>) -> Self {
        let shared = Arc::get_mut(&mut self.shared).expect("unique auth client during setup");
        shared.bind_addr = addr.into();
        self
    }

    pub fn endpoints(&self) -> &KytrixEndpoints {
        &self.shared.endpoints
    }

    pub fn current_user_id(&self) -> Option<SmolStr> {
        match &*self.shared.state.read() {
            InnerState::Active(creds) => Some(creds.user_id.clone()),
            _ => None,
        }
    }

    pub fn cancel_pending_login(&self) {
        if let Some(cancel) = self.shared.pending_login.lock().take() {
            cancel.cancel();
        }
    }

    pub async fn restore_session(&self) -> Result<AuthSessionState, KytrixError> {
        let _guard = self.shared.refresh_gate.lock().await;
        let stored = self
            .shared
            .secrets
            .get(&SecretKey::KytrixOAuth)
            .await
            .map_err(|_| KytrixError::Authentication)?;

        let Some(raw) = stored else {
            self.shared
                .set_terminal_state(InnerState::SignedOut, AuthSessionState::SignedOut);
            return Ok(AuthSessionState::SignedOut);
        };

        let Some(record) = decode_persisted_record(raw.as_str()) else {
            let _ = self
                .shared
                .persist_record(&PersistedAuthRecord::Invalidated)
                .await;
            self.shared
                .set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
            return Ok(AuthSessionState::Invalidated);
        };

        match record {
            PersistedAuthRecord::RefreshOutcomeUnknown => {
                self.shared.set_terminal_state(
                    InnerState::RefreshOutcomeUnknown,
                    AuthSessionState::RefreshOutcomeUnknown,
                );
                Ok(AuthSessionState::RefreshOutcomeUnknown)
            }
            PersistedAuthRecord::Invalidated => {
                self.shared
                    .set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
                Ok(AuthSessionState::Invalidated)
            }
            PersistedAuthRecord::Active {
                user_id,
                refresh_token,
                private_key,
            } => {
                let valid_user = is_valid_lowercase_uuid(user_id.as_str());
                let valid_rt = !refresh_token.is_empty();
                let dpop_key = DpopKey::from_scalar_b64(private_key.as_str());
                let (true, true, Ok(dpop_key)) = (valid_user, valid_rt, dpop_key) else {
                    let _ = self
                        .shared
                        .persist_record(&PersistedAuthRecord::Invalidated)
                        .await;
                    self.shared
                        .set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
                    return Ok(AuthSessionState::Invalidated);
                };

                *self.shared.state.write() = InnerState::Active(Box::new(ActiveCredentials {
                    user_id: user_id.clone(),
                    refresh_token: refresh_token.clone(),
                    dpop_key: dpop_key.clone(),
                    access: None,
                }));
                let _ = self
                    .shared
                    .refresh_locked(user_id, refresh_token, dpop_key)
                    .await?;
                Ok(self.shared.session_tx.borrow().clone())
            }
        }
    }

    pub async fn access_token(
        &self,
        early_margin_secs: u64,
    ) -> Result<(Zeroizing<String>, DpopKey), KytrixError> {
        let (tok, key, _) = self.access_token_with_user(early_margin_secs).await?;
        Ok((tok, key))
    }

    pub(crate) async fn access_token_with_user(
        &self,
        early_margin_secs: u64,
    ) -> Result<(Zeroizing<String>, DpopKey, SmolStr), KytrixError> {
        let now = (self.shared.clock)();
        if let Some(triple) = self.shared.cached_token_if_fresh(now, early_margin_secs) {
            return Ok(triple);
        }

        let _guard = self.shared.refresh_gate.lock().await;
        let now = (self.shared.clock)();
        if let Some(triple) = self.shared.cached_token_if_fresh(now, early_margin_secs) {
            return Ok(triple);
        }

        let (user_id, refresh_token, dpop_key) = match &*self.shared.state.read() {
            InnerState::SignedOut => return Err(KytrixError::NotSignedIn),
            InnerState::RefreshOutcomeUnknown | InnerState::Invalidated => {
                return Err(KytrixError::Authentication);
            }
            InnerState::Active(creds) => (
                creds.user_id.clone(),
                creds.refresh_token.clone(),
                creds.dpop_key.clone(),
            ),
        };

        self.shared
            .refresh_locked(user_id, refresh_token, dpop_key)
            .await
    }

    pub fn apply_live_identity(&self, identity: AccountIdentity) {
        let is_active_user = matches!(
            &*self.shared.state.read(),
            InnerState::Active(creds) if creds.user_id == identity.user_id
        );
        if !is_active_user {
            return;
        }
        self.shared.session_tx.send_if_modified(|current| {
            let next = AuthSessionState::SignedIn(identity);
            if *current == next {
                false
            } else {
                *current = next;
                true
            }
        });
    }

    pub async fn invalidate_session(&self) {
        let _guard = self.shared.refresh_gate.lock().await;
        let _ = self
            .shared
            .persist_record(&PersistedAuthRecord::Invalidated)
            .await;
        self.shared
            .set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
    }

    pub(crate) fn clear_cached_access_token(&self) {
        if let InnerState::Active(creds) = &mut *self.shared.state.write() {
            creds.access = None;
        }
    }
}

impl AuthShared {
    fn cached_token_if_fresh(
        &self,
        now_secs: i64,
        early_margin_secs: u64,
    ) -> Option<(Zeroizing<String>, DpopKey, SmolStr)> {
        let guard = self.state.read();
        let InnerState::Active(creds) = &*guard else {
            return None;
        };
        let access = creds.access.as_ref()?;
        let deadline =
            now_secs.saturating_add(i64::try_from(early_margin_secs).unwrap_or(i64::MAX));
        if deadline < access.expires_at_secs {
            Some((
                access.access_token.clone(),
                creds.dpop_key.clone(),
                creds.user_id.clone(),
            ))
        } else {
            None
        }
    }

    fn set_terminal_state(&self, inner: InnerState, session: AuthSessionState) {
        *self.state.write() = inner;
        let _ = self.session_tx.send_replace(session);
    }

    async fn persist_record(&self, record: &PersistedAuthRecord) -> Result<(), KytrixError> {
        let json = Zeroizing::new(
            serde_json::to_string(record).expect("valid persisted auth record json"),
        );
        if json.len() > MAX_OAUTH_SECRET_BYTES {
            return Err(KytrixError::Authentication);
        }
        self.secrets
            .set(&SecretKey::KytrixOAuth, json)
            .await
            .map_err(|_| KytrixError::Authentication)
    }

    async fn exchange_authorization_code(
        &self,
        code: Zeroizing<String>,
        redirect_uri: SmolStr,
        code_verifier: Zeroizing<String>,
        dpop_key: DpopKey,
    ) -> Result<AccountIdentity, KytrixError> {
        let _guard = self.refresh_gate.lock().await;
        let token_url = self.endpoints.oauth_token_url();
        let now = (self.clock)();
        let dpop_proof = dpop_key.sign_proof("POST", token_url.as_str(), None, None, now);

        let form_body = Zeroizing::new(
            form_urlencoded::Serializer::new(String::new())
                .append_pair("grant_type", "authorization_code")
                .append_pair("client_id", CLIENT_ID)
                .append_pair("code", code.as_str())
                .append_pair("redirect_uri", redirect_uri.as_str())
                .append_pair("code_verifier", code_verifier.as_str())
                .finish(),
        );

        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        headers.insert(
            HeaderName::from_static("dpop"),
            HeaderValue::from_str(&dpop_proof).expect("valid ascii dpop header"),
        );

        let cancel = self.transport.lifecycle().token();
        let response = self
            .transport
            .http()
            .send(
                HttpRequest {
                    route_key: ROUTE_KEY_KYTRIX,
                    method: Method::POST,
                    url: token_url,
                    profile: HttpProfile::api(),
                    headers,
                    body: Some(Bytes::copy_from_slice(form_body.as_bytes())),
                },
                &cancel,
            )
            .await
            .map_err(map_transport_error)?;

        let status = response.status;
        let body = response
            .read_bytes_limited(MAX_OAUTH_BODY_BYTES, &cancel)
            .await
            .map_err(map_transport_error)?;

        if status != StatusCode::OK {
            return Err(map_api_error_status(status, &body));
        }

        let validated = parse_token_response(&body)?;
        let record = PersistedAuthRecord::Active {
            user_id: validated.identity.user_id.clone(),
            refresh_token: validated.refresh_token.clone(),
            private_key: dpop_key.export_scalar_b64(),
        };
        self.persist_record(&record).await?;

        let now = (self.clock)();
        let expires_at_secs =
            now.saturating_add(i64::try_from(validated.expires_in).unwrap_or(i64::MAX));
        let identity = validated.identity;
        *self.state.write() = InnerState::Active(Box::new(ActiveCredentials {
            user_id: identity.user_id.clone(),
            refresh_token: validated.refresh_token,
            dpop_key,
            access: Some(CachedAccessToken {
                access_token: validated.access_token,
                expires_at_secs,
            }),
        }));
        let _ = self
            .session_tx
            .send_replace(AuthSessionState::SignedIn(identity.clone()));
        Ok(identity)
    }

    async fn refresh_locked(
        &self,
        prior_user_id: SmolStr,
        prior_refresh_token: Zeroizing<String>,
        dpop_key: DpopKey,
    ) -> Result<(Zeroizing<String>, DpopKey, SmolStr), KytrixError> {
        let prior_record = PersistedAuthRecord::Active {
            user_id: prior_user_id.clone(),
            refresh_token: prior_refresh_token.clone(),
            private_key: dpop_key.export_scalar_b64(),
        };

        self.persist_record(&PersistedAuthRecord::RefreshOutcomeUnknown)
            .await?;

        let token_url = self.endpoints.oauth_token_url();
        let now = (self.clock)();
        let dpop_proof = dpop_key.sign_proof("POST", token_url.as_str(), None, None, now);

        let form_body = Zeroizing::new(
            form_urlencoded::Serializer::new(String::new())
                .append_pair("grant_type", "refresh_token")
                .append_pair("client_id", CLIENT_ID)
                .append_pair("refresh_token", prior_refresh_token.as_str())
                .finish(),
        );

        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        headers.insert(
            HeaderName::from_static("dpop"),
            HeaderValue::from_str(&dpop_proof).expect("valid ascii dpop header"),
        );

        let cancel = self.transport.lifecycle().token();
        let send_res = self
            .transport
            .http()
            .send(
                HttpRequest {
                    route_key: ROUTE_KEY_KYTRIX,
                    method: Method::POST,
                    url: token_url,
                    profile: HttpProfile::api(),
                    headers,
                    body: Some(Bytes::copy_from_slice(form_body.as_bytes())),
                },
                &cancel,
            )
            .await;

        let response = match send_res {
            Ok(resp) => resp,
            Err(err) => {
                if is_replay_safe_transport_error(&err)
                    && self.persist_record(&prior_record).await.is_ok()
                {
                    return Err(map_transport_error(err));
                }
                self.set_terminal_state(
                    InnerState::RefreshOutcomeUnknown,
                    AuthSessionState::RefreshOutcomeUnknown,
                );
                return Err(KytrixError::Authentication);
            }
        };

        let status = response.status;
        let Ok(body) = response
            .read_bytes_limited(MAX_OAUTH_BODY_BYTES, &cancel)
            .await
        else {
            self.set_terminal_state(
                InnerState::RefreshOutcomeUnknown,
                AuthSessionState::RefreshOutcomeUnknown,
            );
            return Err(KytrixError::Authentication);
        };

        if status == StatusCode::OK {
            let Ok(validated) = parse_token_response(&body) else {
                self.set_terminal_state(
                    InnerState::RefreshOutcomeUnknown,
                    AuthSessionState::RefreshOutcomeUnknown,
                );
                return Err(KytrixError::Authentication);
            };
            if validated.identity.user_id != prior_user_id {
                self.set_terminal_state(
                    InnerState::RefreshOutcomeUnknown,
                    AuthSessionState::RefreshOutcomeUnknown,
                );
                return Err(KytrixError::Authentication);
            }

            let next_record = PersistedAuthRecord::Active {
                user_id: validated.identity.user_id.clone(),
                refresh_token: validated.refresh_token.clone(),
                private_key: dpop_key.export_scalar_b64(),
            };
            if self.persist_record(&next_record).await.is_err() {
                let _ = self.persist_record(&PersistedAuthRecord::Invalidated).await;
                self.set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
                return Err(KytrixError::Authentication);
            }

            let now = (self.clock)();
            let expires_at_secs =
                now.saturating_add(i64::try_from(validated.expires_in).unwrap_or(i64::MAX));
            let access_token = validated.access_token.clone();
            let identity = validated.identity;
            *self.state.write() = InnerState::Active(Box::new(ActiveCredentials {
                user_id: identity.user_id.clone(),
                refresh_token: validated.refresh_token,
                dpop_key: dpop_key.clone(),
                access: Some(CachedAccessToken {
                    access_token: validated.access_token,
                    expires_at_secs,
                }),
            }));
            let user_id = identity.user_id.clone();
            let _ = self
                .session_tx
                .send_replace(AuthSessionState::SignedIn(identity));
            return Ok((access_token, dpop_key, user_id));
        }

        if status.is_server_error() {
            self.set_terminal_state(
                InnerState::RefreshOutcomeUnknown,
                AuthSessionState::RefreshOutcomeUnknown,
            );
            return Err(KytrixError::Authentication);
        }

        if is_invalidation_error(&body) {
            let _ = self.persist_record(&PersistedAuthRecord::Invalidated).await;
            self.set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
            return Err(KytrixError::Authentication);
        }

        if self.persist_record(&prior_record).await.is_ok() {
            return Err(map_api_error_status(status, &body));
        }

        self.set_terminal_state(
            InnerState::RefreshOutcomeUnknown,
            AuthSessionState::RefreshOutcomeUnknown,
        );
        Err(KytrixError::Authentication)
    }

    async fn revoke_refresh_token(&self, token: Zeroizing<String>) {
        let revoke_url = self.endpoints.oauth_revoke_url();
        let form_body = Zeroizing::new(
            form_urlencoded::Serializer::new(String::new())
                .append_pair("token", token.as_str())
                .append_pair("token_type_hint", "refresh_token")
                .append_pair("client_id", CLIENT_ID)
                .finish(),
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        let cancel = self.transport.lifecycle().token();
        let _ = self
            .transport
            .http()
            .send(
                HttpRequest {
                    route_key: ROUTE_KEY_KYTRIX,
                    method: Method::POST,
                    url: revoke_url,
                    profile: HttpProfile::api(),
                    headers,
                    body: Some(Bytes::copy_from_slice(form_body.as_bytes())),
                },
                &cancel,
            )
            .await;
    }
}

impl KytrixAuthService for AuthClient {
    fn session_state(&self) -> AuthSessionState {
        self.shared.session_tx.borrow().clone()
    }

    fn subscribe_session(&self) -> watch::Receiver<AuthSessionState> {
        self.shared.session_tx.subscribe()
    }

    fn account_portal_url(&self) -> &str {
        self.shared.endpoints.account_portal_url()
    }

    fn start_browser_login(
        &self,
    ) -> BoxFuture<'_, Result<(LoginFlowStarted, LoginCompletion), KytrixError>> {
        Box::pin(async move {
            self.cancel_pending_login();
            let dpop_key = DpopKey::generate();
            let pkce = PkceChallenge::generate();
            let loopback = LoopbackCallbackServer::bind_addr(
                self.shared.bind_addr.as_str(),
                self.shared.runtime.clone(),
            )
            .await?
            .with_timeouts(self.shared.attempt_ttl, self.shared.conn_read_timeout);
            let redirect_uri = loopback.redirect_uri();
            let authorize_url = self.shared.endpoints.authorize_url(
                redirect_uri.as_str(),
                pkce.state.as_str(),
                pkce.code_challenge.as_str(),
                dpop_key.thumbprint(),
            );

            let cancel = self.shared.transport.lifecycle().token().child_token();
            *self.shared.pending_login.lock() = Some(cancel.clone());

            let shared = Arc::clone(&self.shared);
            let state = pkce.state;
            let code_verifier = pkce.code_verifier;
            let (tx, rx) = oneshot::channel();
            self.shared.runtime.spawn(async move {
                let outcome = match loopback.wait_for_callback(state, cancel).await {
                    Ok(code) => {
                        shared
                            .exchange_authorization_code(
                                code,
                                redirect_uri,
                                code_verifier,
                                dpop_key,
                            )
                            .await
                    }
                    Err(err) => Err(err),
                };
                let _ = tx.send(outcome);
            });
            let completion: LoginCompletion =
                Box::pin(async move { rx.await.unwrap_or(Err(KytrixError::Cancelled)) });

            Ok((LoginFlowStarted { authorize_url }, completion))
        })
    }

    fn cancel_pending_login(&self) {
        AuthClient::cancel_pending_login(self);
    }

    fn restore_session(&self) -> BoxFuture<'_, Result<AuthSessionState, KytrixError>> {
        Box::pin(AuthClient::restore_session(self))
    }

    fn dashboard_handoff_url(&self) -> BoxFuture<'_, Result<SmolStr, KytrixError>> {
        Box::pin(async move {
            let (access_token, dpop_key) = self.access_token(DEFAULT_EARLY_REFRESH_SECS).await?;
            let url = self.shared.endpoints.dashboard_handoff_url();
            let now = (self.shared.clock)();
            let proof =
                dpop_key.sign_proof("POST", url.as_str(), Some(access_token.as_str()), None, now);
            let auth_header = Zeroizing::new(format!("DPoP {}", access_token.as_str()));

            let mut headers = HeaderMap::new();
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_str(auth_header.as_str()).expect("valid ascii auth header"),
            );
            headers.insert(
                HeaderName::from_static("dpop"),
                HeaderValue::from_str(&proof).expect("valid ascii dpop header"),
            );

            let cancel = self.shared.transport.lifecycle().token();
            let response = self
                .shared
                .transport
                .http()
                .send(
                    HttpRequest {
                        route_key: ROUTE_KEY_KYTRIX,
                        method: Method::POST,
                        url,
                        profile: HttpProfile::api(),
                        headers,
                        body: None,
                    },
                    &cancel,
                )
                .await
                .map_err(map_transport_error)?;

            let status = response.status;
            let body = response
                .read_bytes_limited(MAX_OAUTH_BODY_BYTES, &cancel)
                .await
                .map_err(map_transport_error)?;

            if status != StatusCode::OK {
                if is_invalidation_error(&body) {
                    self.invalidate_session().await;
                    return Err(KytrixError::Authentication);
                }
                return Err(map_api_error_status(status, &body));
            }

            let dto: DashboardHandoffResponseDto =
                serde_json::from_slice(&body).map_err(|_| KytrixError::Protocol {
                    reason: SmolStr::new_static("invalid dashboard handoff response"),
                })?;

            if !is_valid_handoff_code(dto.code.as_str()) {
                return Err(KytrixError::Protocol {
                    reason: SmolStr::new_static("invalid dashboard handoff code"),
                });
            }

            Ok(self
                .shared
                .endpoints
                .dashboard_url_with_code(dto.code.as_str()))
        })
    }

    fn sign_out(&self) -> BoxFuture<'_, Result<(), KytrixError>> {
        Box::pin(async move {
            self.cancel_pending_login();
            let _guard = self.shared.refresh_gate.lock().await;
            let prior_token = match &*self.shared.state.read() {
                InnerState::Active(creds) => Some(creds.refresh_token.clone()),
                _ => None,
            };
            if let Some(token) = prior_token {
                self.shared.revoke_refresh_token(token).await;
            }
            self.shared
                .set_terminal_state(InnerState::SignedOut, AuthSessionState::SignedOut);
            self.shared
                .secrets
                .delete(&SecretKey::KytrixOAuth)
                .await
                .map_err(|_| KytrixError::Authentication)
        })
    }
}

fn decode_persisted_record(raw: &str) -> Option<PersistedAuthRecord> {
    if raw.len() > MAX_OAUTH_SECRET_BYTES {
        return None;
    }
    serde_json::from_str(raw).ok()
}

pub(crate) fn is_valid_lowercase_uuid(raw: &str) -> bool {
    if raw.len() != 36 {
        return false;
    }
    Uuid::parse_str(raw)
        .ok()
        .is_some_and(|u| u.hyphenated().to_string() == raw)
}

pub(crate) fn is_valid_handoff_code(raw: &str) -> bool {
    raw.len() == B64URL_32_LEN
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_invalidation_error(body: &[u8]) -> bool {
    serde_json::from_slice::<ApiErrorEnvelope>(body)
        .ok()
        .is_some_and(|env| {
            matches!(
                env.error.code.as_str(),
                "INVALID_GRANT" | "TOKEN_REUSE_DETECTED" | "USER_DISABLED"
            )
        })
}

fn parse_token_response(body: &[u8]) -> Result<ValidatedToken, KytrixError> {
    let dto: TokenResponseDto =
        serde_json::from_slice(body).map_err(|_| KytrixError::Protocol {
            reason: SmolStr::new_static("invalid oauth token response json"),
        })?;

    let display_name = dto.kytrix_display_name.trim();
    if dto.access_token.is_empty()
        || !dto.access_token.bytes().all(|b| b.is_ascii_graphic())
        || dto.refresh_token.is_empty()
        || dto.token_type.as_str() != "DPoP"
        || dto.expires_in == 0
        || dto.scope.as_str() != SCOPE
        || !is_valid_lowercase_uuid(dto.kytrix_user_id.as_str())
        || display_name.is_empty()
        || display_name.len() > MAX_DISPLAY_NAME_LEN
        || display_name.chars().any(char::is_control)
        || dto.kytrix_identities.len() > MAX_LINKED_IDENTITIES
    {
        return Err(KytrixError::Protocol {
            reason: SmolStr::new_static("invalid oauth token response fields"),
        });
    }

    for linked in &dto.kytrix_identities {
        if let Some(handle) = &linked.display_handle
            && (handle.len() > MAX_DISPLAY_HANDLE_LEN || handle.chars().any(char::is_control))
        {
            return Err(KytrixError::Protocol {
                reason: SmolStr::new_static("invalid oauth linked identity"),
            });
        }
    }

    Ok(ValidatedToken {
        access_token: dto.access_token,
        expires_in: dto.expires_in,
        refresh_token: dto.refresh_token,
        identity: AccountIdentity {
            user_id: dto.kytrix_user_id,
            display_name: SmolStr::new(display_name),
            plan: dto.kytrix_plan_code,
            identities: dto.kytrix_identities,
        },
    })
}

pub(crate) fn is_replay_safe_transport_error(err: &TransportError) -> bool {
    err.is_connect_only() || matches!(err, TransportError::Closed)
}

fn map_api_error_status(status: StatusCode, body: &[u8]) -> KytrixError {
    if is_invalidation_error(body) {
        return KytrixError::Authentication;
    }
    if let Ok(env) = serde_json::from_slice::<ApiErrorEnvelope>(body) {
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return KytrixError::Authentication;
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return KytrixError::RateLimited;
        }
        if status.is_server_error() {
            return KytrixError::UpstreamUnavailable;
        }
        return KytrixError::Protocol {
            reason: if env.error.message.is_empty() {
                env.error.code
            } else {
                format_smolstr!("{}: {}", env.error.code, env.error.message)
            },
        };
    }
    map_non_ok_status(status)
}

pub(crate) fn map_non_ok_status(status: StatusCode) -> KytrixError {
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        KytrixError::Authentication
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        KytrixError::RateLimited
    } else if status.is_server_error() {
        KytrixError::UpstreamUnavailable
    } else {
        KytrixError::Protocol {
            reason: format_smolstr!("unexpected http status {}", status.as_u16()),
        }
    }
}

pub(crate) fn map_transport_error(err: TransportError) -> KytrixError {
    match err {
        TransportError::Cancelled => KytrixError::Cancelled,
        TransportError::Closed => KytrixError::Closed,
        other if other.is_timeout() => KytrixError::Timeout,
        other => KytrixError::Network {
            reason: SmolStr::new(other.to_string()),
        },
    }
}
