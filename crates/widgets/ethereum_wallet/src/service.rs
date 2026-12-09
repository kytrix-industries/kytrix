use std::sync::Arc;

use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    engine::{EthereumWalletTransfer, KytrixAccountSession, KytrixSessionState},
    ethereum_wallet::{
        EthereumWalletApiError, EthereumWalletMutationOutcome, EthereumWalletSelection,
    },
};
use network::transport::{error::TransportError, subscription::SubscriptionStatus};
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use ui_core::platform::Dispatcher;
use widget::prelude::{ChannelSender, KeyedRpcRunner, RpcCompletion, StreamScope, WidgetChannel};

use crate::model::{EthereumWalletError, SelectionData, extract_session_limit};

const STREAM_EVENT_CAPACITY: usize = 256;
const SESSION_EVENT_CAPACITY: usize = 16;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum StreamSlot {
    SessionState,
    Transfers,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SelectionRpcSlot {
    Fetch,
    Mutate,
}

pub enum SelectionRpcOutput {
    Fetched(Result<SelectionData, EthereumWalletApiError>),
    Added {
        requested: SmolStr,
        outcome: EthereumWalletMutationOutcome<EthereumWalletSelection>,
    },
    Deleted {
        requested: SmolStr,
        outcome: EthereumWalletMutationOutcome<()>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionLimitSnapshot {
    pub revision: u64,
    pub limit: u32,
}

pub enum WalletStreamEvent {
    Connecting,
    SessionReady(KytrixAccountSession),
    Active,
    Transfer(EthereumWalletTransfer),
    Failed(EthereumWalletError),
}

pub struct EthereumWalletService {
    connector: Arc<KytrixServiceConnector>,
    streams: StreamScope<StreamSlot>,
    rpc: KeyedRpcRunner<SelectionRpcSlot, SelectionRpcOutput>,
    transfer_channel: WidgetChannel<WalletStreamEvent, (), ()>,
    session_channel: WidgetChannel<Option<SessionLimitSnapshot>, (), ()>,
}

impl EthereumWalletService {
    pub fn new(
        connector: Arc<KytrixServiceConnector>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            connector,
            streams: StreamScope::new(runtime.clone()),
            rpc: KeyedRpcRunner::new(runtime, dispatcher.clone()),
            transfer_channel: WidgetChannel::new(STREAM_EVENT_CAPACITY, dispatcher.clone()),
            session_channel: WidgetChannel::new(SESSION_EVENT_CAPACITY, dispatcher),
        }
    }

    pub fn current_session_limit(&self) -> Option<SessionLimitSnapshot> {
        let rx = self.connector.subscribe_session_state();
        read_session_limit(&rx)
    }

    pub fn start_session_watch(&mut self) {
        if self.streams.is_active(&StreamSlot::SessionState) {
            return;
        }
        let epoch = self.session_channel.advance_epoch();
        let sender = self.session_channel.sender_for_epoch(epoch);
        let connector = Arc::clone(&self.connector);
        self.streams
            .start_or_replace(StreamSlot::SessionState, move |_epoch, token| async move {
                run_session_watch(connector, sender, token).await;
            });
    }

    pub fn start_stream(&mut self, account_id: SmolStr) {
        self.stop_stream();
        let epoch = self.transfer_channel.advance_epoch();
        let sender = self.transfer_channel.sender_for_epoch(epoch);
        let connector = Arc::clone(&self.connector);
        self.streams
            .start_or_replace(StreamSlot::Transfers, move |_epoch, token| async move {
                run_wallet_stream(connector, account_id, sender, token).await;
            });
    }

    pub fn stop_stream(&mut self) {
        self.streams.stop(&StreamSlot::Transfers);
        let _ = self.transfer_channel.advance_epoch();
    }

    pub fn fetch_selections(&mut self, session: KytrixAccountSession) {
        self.rpc.call(SelectionRpcSlot::Fetch, move |token| async move {
            let response = tokio::select! {
                biased;
                () = token.cancelled() => return SelectionRpcOutput::Fetched(Err(EthereumWalletApiError::Closed)),
                result = session.fetch_ethereum_wallet_selections() => result,
            };
            SelectionRpcOutput::Fetched(response.map(SelectionData::from_response))
        });
    }

    pub fn add_selection(&mut self, session: KytrixAccountSession, address: SmolStr) {
        self.rpc.call(SelectionRpcSlot::Mutate, move |token| async move {
            let outcome = tokio::select! {
                biased;
                () = token.cancelled() => EthereumWalletMutationOutcome::Rejected(EthereumWalletApiError::Closed),
                outcome = session.add_ethereum_wallet_selection(&address) => outcome,
            };
            SelectionRpcOutput::Added {
                requested: address,
                outcome,
            }
        });
    }

    pub fn delete_selection(&mut self, session: KytrixAccountSession, address: SmolStr) {
        self.rpc.call(SelectionRpcSlot::Mutate, move |token| async move {
            let outcome = tokio::select! {
                biased;
                () = token.cancelled() => EthereumWalletMutationOutcome::Rejected(EthereumWalletApiError::Closed),
                outcome = session.delete_ethereum_wallet_selection(&address) => outcome,
            };
            SelectionRpcOutput::Deleted {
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

    pub fn drain_stream_events(&mut self) -> Vec<WalletStreamEvent> {
        self.transfer_channel.drain_events()
    }

    pub fn drain_rpc_results(
        &mut self,
    ) -> Vec<RpcCompletion<SelectionRpcSlot, SelectionRpcOutput>> {
        self.rpc.drain()
    }

    pub fn drain_session_limits(&mut self) -> Vec<Option<SessionLimitSnapshot>> {
        self.session_channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.stop_all();
    }
}

fn read_session_limit(
    rx: &watch::Receiver<Option<KytrixSessionState>>,
) -> Option<SessionLimitSnapshot> {
    rx.borrow().as_ref().map(|state| SessionLimitSnapshot {
        revision: state.entitlement_revision,
        limit: extract_session_limit(state),
    })
}

async fn run_session_watch(
    connector: Arc<KytrixServiceConnector>,
    sender: ChannelSender<Option<SessionLimitSnapshot>, (), ()>,
    token: CancellationToken,
) {
    let mut rx = connector.subscribe_session_state();
    let mut last = rx
        .borrow_and_update()
        .as_ref()
        .map(|state| SessionLimitSnapshot {
            revision: state.entitlement_revision,
            limit: extract_session_limit(state),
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
                let next = rx.borrow_and_update().as_ref().map(|state| SessionLimitSnapshot {
                    revision: state.entitlement_revision,
                    limit: extract_session_limit(state),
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

async fn run_wallet_stream(
    connector: Arc<KytrixServiceConnector>,
    account_id: SmolStr,
    sender: ChannelSender<WalletStreamEvent, (), ()>,
    token: CancellationToken,
) {
    if sender
        .send_event(WalletStreamEvent::Connecting)
        .await
        .is_err()
    {
        return;
    }

    let session_result = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = connector.acquire_account_session(&account_id) => result,
    };
    let session = match session_result {
        Ok(session) => session,
        Err(error) => {
            let _ = sender
                .send_event(WalletStreamEvent::Failed(
                    EthereumWalletError::from_service(error),
                ))
                .await;
            return;
        }
    };

    if session.profile().account_id() != account_id.as_str() {
        let _ = sender
            .send_event(WalletStreamEvent::Failed(EthereumWalletError::Api(
                EthereumWalletApiError::AccountChanged,
            )))
            .await;
        return;
    }

    if sender
        .send_event(WalletStreamEvent::SessionReady(session.clone()))
        .await
        .is_err()
    {
        return;
    }

    let subscription_result = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = session.subscribe_ethereum_wallet() => result,
    };
    let mut subscription = match subscription_result {
        Ok(subscription) => subscription,
        Err(error) => {
            let _ = sender
                .send_event(WalletStreamEvent::Failed(
                    EthereumWalletError::from_service(error),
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
                let transfer = match event {
                    Ok(transfer) => transfer,
                    Err(error) => {
                        let _ = sender
                            .send_event(WalletStreamEvent::Failed(EthereumWalletError::Transport(error)))
                            .await;
                        return;
                    }
                };
                if sender
                    .send_event(WalletStreamEvent::Transfer(transfer))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

async fn handle_subscription_status(
    status: SubscriptionStatus,
    sender: &ChannelSender<WalletStreamEvent, (), ()>,
    published_active: &mut bool,
) -> bool {
    match status {
        SubscriptionStatus::Connecting | SubscriptionStatus::Reconnecting => {
            if *published_active {
                *published_active = false;
                return sender
                    .send_event(WalletStreamEvent::Connecting)
                    .await
                    .is_ok();
            }
            true
        }
        SubscriptionStatus::Active => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(WalletStreamEvent::Active).await.is_ok();
            }
            true
        }
        SubscriptionStatus::Closing => true,
        SubscriptionStatus::Closed => {
            let _ = sender
                .send_event(WalletStreamEvent::Failed(EthereumWalletError::Transport(
                    TransportError::Closed,
                )))
                .await;
            false
        }
        SubscriptionStatus::Failed(error) => {
            let _ = sender
                .send_event(WalletStreamEvent::Failed(EthereumWalletError::Transport(
                    error,
                )))
                .await;
            false
        }
    }
}
