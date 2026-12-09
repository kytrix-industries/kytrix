use std::sync::Arc;

use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    engine::{KytrixAccountSession, KytrixServiceError, KytrixSessionState, SolanaWalletTransfer},
    solana_wallet::{SolanaWalletApiError, SolanaWalletMutationOutcome, SolanaWalletSelection},
};
use network::transport::{error::TransportError, subscription::SubscriptionStatus};
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use ui_core::platform::Dispatcher;
use widget::prelude::{ChannelSender, KeyedRpcRunner, RpcCompletion, StreamScope, WidgetChannel};

use crate::model::{SelectionData, SessionQuota, SolanaWalletError, extract_solana_wallet_limit};

const TRANSFER_EVENT_CAPACITY: usize = 256;
const SESSION_EVENT_CAPACITY: usize = 16;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum StreamSlot {
    Session,
    Transfers,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SelectionRpcSlot {
    Fetch,
    Mutate,
}

#[derive(Clone, Debug)]
pub enum SelectionRpcResult {
    Fetched(Result<SelectionData, SolanaWalletError>),
    Added {
        requested: SmolStr,
        outcome: SolanaWalletMutationOutcome<SolanaWalletSelection>,
    },
    Deleted {
        requested: SmolStr,
        outcome: SolanaWalletMutationOutcome<()>,
    },
}

pub enum TransferStreamEvent {
    Connecting,
    SessionReady(KytrixAccountSession),
    Active,
    Transfer(SolanaWalletTransfer),
    Failed(SolanaWalletError),
}

pub struct SolanaWalletService {
    connector: Arc<KytrixServiceConnector>,
    rpc: KeyedRpcRunner<SelectionRpcSlot, SelectionRpcResult>,
    streams: StreamScope<StreamSlot>,
    transfer_channel: WidgetChannel<TransferStreamEvent, (), ()>,
    session_channel: WidgetChannel<Option<SessionQuota>, (), ()>,
}

impl SolanaWalletService {
    pub fn new(
        connector: Arc<KytrixServiceConnector>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            connector,
            rpc: KeyedRpcRunner::new(runtime.clone(), dispatcher.clone()),
            streams: StreamScope::new(runtime),
            transfer_channel: WidgetChannel::new(TRANSFER_EVENT_CAPACITY, dispatcher.clone()),
            session_channel: WidgetChannel::new(SESSION_EVENT_CAPACITY, dispatcher),
        }
    }

    pub fn current_session_quota(&self) -> Option<SessionQuota> {
        let rx = self.connector.subscribe_session_state();
        read_session_quota(&rx)
    }

    pub fn start_session_watch(&mut self) {
        if self.streams.is_active(&StreamSlot::Session) {
            return;
        }
        let epoch = self.session_channel.advance_epoch();
        let sender = self.session_channel.sender_for_epoch(epoch);
        let connector = Arc::clone(&self.connector);
        self.streams
            .start_or_replace(StreamSlot::Session, move |_epoch, token| async move {
                run_session_watch(connector, sender, token).await;
            });
    }

    pub fn start_transfers(&mut self, account_id: SmolStr) {
        self.stop_transfers();
        let epoch = self.transfer_channel.advance_epoch();
        let sender = self.transfer_channel.sender_for_epoch(epoch);
        let connector = Arc::clone(&self.connector);
        self.streams
            .start_or_replace(StreamSlot::Transfers, move |_epoch, token| async move {
                run_transfer_stream(connector, account_id, sender, token).await;
            });
    }

    pub fn stop_transfers(&mut self) {
        self.streams.stop(&StreamSlot::Transfers);
        let _ = self.transfer_channel.advance_epoch();
    }

    pub fn fetch_selections(
        &mut self,
        account_id: SmolStr,
        cached_session: Option<KytrixAccountSession>,
    ) {
        let connector = Arc::clone(&self.connector);
        self.rpc.call(SelectionRpcSlot::Fetch, move |token| async move {
            let session = match resolve_session(&connector, &account_id, cached_session, &token).await
            {
                Ok(session) => session,
                Err(error) => return SelectionRpcResult::Fetched(Err(error)),
            };
            let result = tokio::select! {
                biased;
                () = token.cancelled() => return SelectionRpcResult::Fetched(Err(SolanaWalletError::Unavailable)),
                result = session.fetch_solana_wallet_selections() => result,
            };
            let mapped = result
                .map(SelectionData::from_response)
                .map_err(SolanaWalletError::from_api);
            SelectionRpcResult::Fetched(mapped)
        });
    }

    pub fn add_selection(
        &mut self,
        account_id: SmolStr,
        cached_session: Option<KytrixAccountSession>,
        address: SmolStr,
    ) {
        let connector = Arc::clone(&self.connector);
        self.rpc.call(SelectionRpcSlot::Mutate, move |token| async move {
            let session = match resolve_session(&connector, &account_id, cached_session, &token).await
            {
                Ok(session) => session,
                Err(error) => {
                    return SelectionRpcResult::Added {
                        requested: address,
                        outcome: SolanaWalletMutationOutcome::Rejected(map_session_error(error)),
                    };
                }
            };
            let outcome = tokio::select! {
                biased;
                () = token.cancelled() => SolanaWalletMutationOutcome::Rejected(SolanaWalletApiError::Closed),
                outcome = session.add_solana_wallet_selection(address.as_str()) => outcome,
            };
            SelectionRpcResult::Added {
                requested: address,
                outcome,
            }
        });
    }

    pub fn delete_selection(
        &mut self,
        account_id: SmolStr,
        cached_session: Option<KytrixAccountSession>,
        address: SmolStr,
    ) {
        let connector = Arc::clone(&self.connector);
        self.rpc.call(SelectionRpcSlot::Mutate, move |token| async move {
            let session = match resolve_session(&connector, &account_id, cached_session, &token).await
            {
                Ok(session) => session,
                Err(error) => {
                    return SelectionRpcResult::Deleted {
                        requested: address,
                        outcome: SolanaWalletMutationOutcome::Rejected(map_session_error(error)),
                    };
                }
            };
            let outcome = tokio::select! {
                biased;
                () = token.cancelled() => SolanaWalletMutationOutcome::Rejected(SolanaWalletApiError::Closed),
                outcome = session.delete_solana_wallet_selection(address.as_str()) => outcome,
            };
            SelectionRpcResult::Deleted {
                requested: address,
                outcome,
            }
        });
    }

    pub fn stop_all(&mut self) {
        self.rpc.cancel_all();
        self.streams.stop_all();
        let _ = self.transfer_channel.advance_epoch();
        let _ = self.session_channel.advance_epoch();
    }

    pub fn drain_rpc_results(
        &mut self,
    ) -> Vec<RpcCompletion<SelectionRpcSlot, SelectionRpcResult>> {
        self.rpc.drain()
    }

    pub fn drain_transfer_events(&mut self) -> Vec<TransferStreamEvent> {
        self.transfer_channel.drain_events()
    }

    pub fn drain_session_quotas(&mut self) -> Vec<Option<SessionQuota>> {
        self.session_channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.stop_all();
    }
}

fn read_session_quota(rx: &watch::Receiver<Option<KytrixSessionState>>) -> Option<SessionQuota> {
    rx.borrow().as_ref().map(|state| SessionQuota {
        revision: state.entitlement_revision,
        limit: extract_solana_wallet_limit(state),
    })
}

async fn resolve_session(
    connector: &KytrixServiceConnector,
    account_id: &str,
    cached: Option<KytrixAccountSession>,
    token: &CancellationToken,
) -> Result<KytrixAccountSession, SolanaWalletError> {
    if let Some(session) = cached
        && session.profile().account_id() == account_id
    {
        return Ok(session);
    }
    let session = tokio::select! {
        biased;
        () = token.cancelled() => return Err(SolanaWalletError::Unavailable),
        result = connector.acquire_account_session(account_id) => result,
    }
    .map_err(SolanaWalletError::from_service)?;
    if session.profile().account_id() != account_id {
        return Err(SolanaWalletError::Service(
            KytrixServiceError::AccountChanged,
        ));
    }
    Ok(session)
}

fn map_session_error(error: SolanaWalletError) -> SolanaWalletApiError {
    match error {
        SolanaWalletError::Api(api) => api,
        SolanaWalletError::Unavailable => SolanaWalletApiError::Closed,
        SolanaWalletError::EntitlementRequired => SolanaWalletApiError::Unavailable,
        SolanaWalletError::Transport(transport) => SolanaWalletApiError::Transport(transport),
        SolanaWalletError::Service(service) => match service {
            KytrixServiceError::Authentication(_) => SolanaWalletApiError::Authentication,
            KytrixServiceError::AccountChanged => SolanaWalletApiError::AccountChanged,
            KytrixServiceError::Timeout => SolanaWalletApiError::Timeout,
            KytrixServiceError::Closed => SolanaWalletApiError::Closed,
            other => SolanaWalletApiError::Service(other),
        },
    }
}

async fn run_session_watch(
    connector: Arc<KytrixServiceConnector>,
    sender: ChannelSender<Option<SessionQuota>, (), ()>,
    token: CancellationToken,
) {
    let mut rx = connector.subscribe_session_state();
    let mut last = rx.borrow_and_update().as_ref().map(|state| SessionQuota {
        revision: state.entitlement_revision,
        limit: extract_solana_wallet_limit(state),
    });
    if last.is_some() && sender.send_event(last).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => return,
            changed = rx.changed() => {
                if changed.is_err() {
                    return;
                }
                let next = rx.borrow_and_update().as_ref().map(|state| SessionQuota {
                    revision: state.entitlement_revision,
                    limit: extract_solana_wallet_limit(state),
                });
                if next != last {
                    last = next;
                    if sender.send_event(next).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

async fn run_transfer_stream(
    connector: Arc<KytrixServiceConnector>,
    account_id: SmolStr,
    sender: ChannelSender<TransferStreamEvent, (), ()>,
    token: CancellationToken,
) {
    if sender
        .send_event(TransferStreamEvent::Connecting)
        .await
        .is_err()
    {
        return;
    }

    let session = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = connector.acquire_account_session(account_id.as_str()) => result,
    };
    let session = match session {
        Ok(session) => session,
        Err(error) => {
            let _ = sender
                .send_event(TransferStreamEvent::Failed(
                    SolanaWalletError::from_service(error),
                ))
                .await;
            return;
        }
    };
    if session.profile().account_id() != account_id.as_str() {
        let _ = sender
            .send_event(TransferStreamEvent::Failed(SolanaWalletError::Service(
                KytrixServiceError::AccountChanged,
            )))
            .await;
        return;
    }
    if sender
        .send_event(TransferStreamEvent::SessionReady(session.clone()))
        .await
        .is_err()
    {
        return;
    }

    let subscription = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = session.subscribe_solana_wallet() => result,
    };
    let mut subscription = match subscription {
        Ok(subscription) => subscription,
        Err(error) => {
            let _ = sender
                .send_event(TransferStreamEvent::Failed(
                    SolanaWalletError::from_service(error),
                ))
                .await;
            return;
        }
    };

    let mut status_rx = subscription.observe_status();
    let mut published_active = false;

    let initial_status = status_rx.borrow_and_update().clone();
    if !handle_subscription_status(initial_status, &sender, &mut published_active).await {
        return;
    }

    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => return,
            changed = status_rx.changed() => {
                let next_status = if changed.is_err() {
                    SubscriptionStatus::Closed
                } else {
                    status_rx.borrow_and_update().clone()
                };
                if !handle_subscription_status(next_status, &sender, &mut published_active).await {
                    return;
                }
            }
            event = subscription.recv() => {
                match event {
                    Ok(transfer) => {
                        if sender
                            .send_event(TransferStreamEvent::Transfer(transfer))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = sender
                            .send_event(TransferStreamEvent::Failed(
                                SolanaWalletError::Transport(error),
                            ))
                            .await;
                        return;
                    }
                }
            }
        }
    }
}

async fn handle_subscription_status(
    status: SubscriptionStatus,
    sender: &ChannelSender<TransferStreamEvent, (), ()>,
    published_active: &mut bool,
) -> bool {
    match status {
        SubscriptionStatus::Connecting | SubscriptionStatus::Reconnecting => {
            if *published_active {
                *published_active = false;
                return sender
                    .send_event(TransferStreamEvent::Connecting)
                    .await
                    .is_ok();
            }
            true
        }
        SubscriptionStatus::Active => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(TransferStreamEvent::Active).await.is_ok();
            }
            true
        }
        SubscriptionStatus::Closing => true,
        SubscriptionStatus::Closed => {
            let _ = sender
                .send_event(TransferStreamEvent::Failed(SolanaWalletError::Transport(
                    TransportError::Closed,
                )))
                .await;
            false
        }
        SubscriptionStatus::Failed(error) => {
            let _ = sender
                .send_event(TransferStreamEvent::Failed(SolanaWalletError::Transport(
                    error,
                )))
                .await;
            false
        }
    }
}
