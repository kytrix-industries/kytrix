use std::sync::Arc;

use data_core::stream::{StreamCloseReason, StreamEvent, StreamState};
use kytrix_model::{
    domains::{WalletChain, WalletSelection, WalletTransfer},
    error::{KytrixError, MutationOutcome},
    ports::KytrixDataSource,
    session::SessionEntitlements,
};
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{
    ChannelSender, KeyedRpcRunner, RpcCompletion, StreamScope, WidgetChannel,
};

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
        outcome: MutationOutcome<WalletSelection>,
    },
    Deleted {
        requested: SmolStr,
        outcome: MutationOutcome<()>,
    },
}

pub enum TransferStreamEvent {
    Connecting,
    Active,
    GapDetected,
    Transfer(WalletTransfer),
    Failed(SolanaWalletError),
}

pub struct SolanaWalletService {
    source: Arc<dyn KytrixDataSource>,
    rpc: KeyedRpcRunner<SelectionRpcSlot, SelectionRpcResult>,
    streams: StreamScope<StreamSlot>,
    transfer_channel: WidgetChannel<TransferStreamEvent, (), ()>,
    session_channel: WidgetChannel<Option<SessionQuota>, (), ()>,
}

impl SolanaWalletService {
    pub fn new(source: Arc<dyn KytrixDataSource>, runtime: Handle, dispatcher: Dispatcher) -> Self {
        Self {
            source,
            rpc: KeyedRpcRunner::new(runtime.clone(), dispatcher.clone()),
            streams: StreamScope::new(runtime),
            transfer_channel: WidgetChannel::new(TRANSFER_EVENT_CAPACITY, dispatcher.clone()),
            session_channel: WidgetChannel::new(SESSION_EVENT_CAPACITY, dispatcher),
        }
    }

    pub fn current_session_quota(&self) -> Option<SessionQuota> {
        let rx = self.source.subscribe_entitlements();
        read_session_quota(&rx)
    }

    pub fn start_session_watch(&mut self) {
        if self.streams.is_active(&StreamSlot::Session) {
            return;
        }
        let epoch = self.session_channel.advance_epoch();
        let sender = self.session_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::Session, move |_epoch, token| async move {
                run_session_watch(source, sender, token).await;
            });
    }

    pub fn start_transfers(&mut self) {
        self.stop_transfers();
        let epoch = self.transfer_channel.advance_epoch();
        let sender = self.transfer_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::Transfers, move |_epoch, token| async move {
                run_transfer_stream(source, sender, token).await;
            });
    }

    pub fn stop_transfers(&mut self) {
        self.streams.stop(&StreamSlot::Transfers);
        let _ = self.transfer_channel.advance_epoch();
    }

    pub fn fetch_selections(&mut self) {
        let source = Arc::clone(&self.source);
        self.rpc.call(SelectionRpcSlot::Fetch, move |token| async move {
            let result = tokio::select! {
                biased;
                () = token.cancelled() => return SelectionRpcResult::Fetched(Err(SolanaWalletError::Unavailable)),
                result = source.wallet_selections(WalletChain::Solana) => result,
            };
            let mapped = result
                .map(SelectionData::from_page)
                .map_err(SolanaWalletError::from_service);
            SelectionRpcResult::Fetched(mapped)
        });
    }

    pub fn add_selection(&mut self, address: SmolStr) {
        let source = Arc::clone(&self.source);
        self.rpc.call(SelectionRpcSlot::Mutate, move |token| async move {
            let outcome = tokio::select! {
                biased;
                () = token.cancelled() => MutationOutcome::Rejected(KytrixError::Closed),
                outcome = source.add_wallet_selection(WalletChain::Solana, address.clone()) => outcome,
            };
            SelectionRpcResult::Added {
                requested: address,
                outcome,
            }
        });
    }

    pub fn delete_selection(&mut self, address: SmolStr) {
        let source = Arc::clone(&self.source);
        self.rpc.call(SelectionRpcSlot::Mutate, move |token| async move {
            let outcome = tokio::select! {
                biased;
                () = token.cancelled() => MutationOutcome::Rejected(KytrixError::Closed),
                outcome = source.remove_wallet_selection(WalletChain::Solana, address.clone()) => outcome,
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

fn read_session_quota(rx: &watch::Receiver<Option<SessionEntitlements>>) -> Option<SessionQuota> {
    rx.borrow().as_ref().map(|state| SessionQuota {
        revision: state.revision,
        limit: extract_solana_wallet_limit(state),
    })
}

async fn run_session_watch(
    source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<Option<SessionQuota>, (), ()>,
    token: CancellationToken,
) {
    let mut rx = source.subscribe_entitlements();
    let mut last = rx.borrow_and_update().as_ref().map(|state| SessionQuota {
        revision: state.revision,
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
                    revision: state.revision,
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
    source: Arc<dyn KytrixDataSource>,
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

    let subscription = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = source.subscribe_wallet_transfers(WalletChain::Solana) => result,
    };
    let mut stream = match subscription {
        Ok(stream) => stream,
        Err(error) => {
            let _ = sender
                .send_event(TransferStreamEvent::Failed(
                    SolanaWalletError::from_service(error),
                ))
                .await;
            return;
        }
    };

    let mut published_active = false;
    if !handle_stream_state(stream.state(), &sender, &mut published_active).await {
        return;
    }

    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => return,
            event = stream.recv() => {
                match event {
                    None => {
                        let _ = sender
                            .send_event(TransferStreamEvent::Failed(
                                SolanaWalletError::from_stream_closed(
                                    StreamCloseReason::Disconnected,
                                ),
                            ))
                            .await;
                        return;
                    }
                    Some(StreamEvent::Status(state)) => {
                        if !handle_stream_state(state, &sender, &mut published_active).await {
                            return;
                        }
                    }
                    Some(StreamEvent::GapDetected) => {
                        if sender
                            .send_event(TransferStreamEvent::GapDetected)
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Some(StreamEvent::Item(transfer)) => {
                        if sender
                            .send_event(TransferStreamEvent::Transfer(transfer))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
        }
    }
}

async fn handle_stream_state(
    state: StreamState,
    sender: &ChannelSender<TransferStreamEvent, (), ()>,
    published_active: &mut bool,
) -> bool {
    match state {
        StreamState::Connecting | StreamState::Reconnecting { .. } | StreamState::Resyncing => {
            if *published_active {
                *published_active = false;
                return sender
                    .send_event(TransferStreamEvent::Connecting)
                    .await
                    .is_ok();
            }
            true
        }
        StreamState::Live => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(TransferStreamEvent::Active).await.is_ok();
            }
            true
        }
        StreamState::Closed(reason) => {
            let _ = sender
                .send_event(TransferStreamEvent::Failed(
                    SolanaWalletError::from_stream_closed(reason),
                ))
                .await;
            false
        }
    }
}
