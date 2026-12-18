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
    Fetched(Result<SelectionData, KytrixError>),
    Added {
        requested: SmolStr,
        outcome: MutationOutcome<WalletSelection>,
    },
    Deleted {
        requested: SmolStr,
        outcome: MutationOutcome<()>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionLimitSnapshot {
    pub revision: u64,
    pub limit: u32,
}

pub enum WalletStreamEvent {
    Connecting,
    Active,
    GapDetected,
    Transfer(WalletTransfer),
    Failed(EthereumWalletError),
}

pub struct EthereumWalletService {
    source: Arc<dyn KytrixDataSource>,
    streams: StreamScope<StreamSlot>,
    rpc: KeyedRpcRunner<SelectionRpcSlot, SelectionRpcOutput>,
    transfer_channel: WidgetChannel<WalletStreamEvent, (), ()>,
    session_channel: WidgetChannel<Option<SessionLimitSnapshot>, (), ()>,
}

impl EthereumWalletService {
    pub fn new(source: Arc<dyn KytrixDataSource>, runtime: Handle, dispatcher: Dispatcher) -> Self {
        Self {
            source,
            streams: StreamScope::new(runtime.clone()),
            rpc: KeyedRpcRunner::new(runtime, dispatcher.clone()),
            transfer_channel: WidgetChannel::new(STREAM_EVENT_CAPACITY, dispatcher.clone()),
            session_channel: WidgetChannel::new(SESSION_EVENT_CAPACITY, dispatcher),
        }
    }

    pub fn current_session_limit(&self) -> Option<SessionLimitSnapshot> {
        let rx = self.source.subscribe_entitlements();
        read_session_limit(&rx)
    }

    pub fn start_session_watch(&mut self) {
        if self.streams.is_active(&StreamSlot::SessionState) {
            return;
        }
        let epoch = self.session_channel.advance_epoch();
        let sender = self.session_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::SessionState, move |_epoch, token| async move {
                run_session_watch(source, sender, token).await;
            });
    }

    pub fn start_stream(&mut self) {
        self.stop_stream();
        let epoch = self.transfer_channel.advance_epoch();
        let sender = self.transfer_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::Transfers, move |_epoch, token| async move {
                run_wallet_stream(source, sender, token).await;
            });
    }

    pub fn stop_stream(&mut self) {
        self.streams.stop(&StreamSlot::Transfers);
        let _ = self.transfer_channel.advance_epoch();
    }

    pub fn fetch_selections(&mut self) {
        let source = Arc::clone(&self.source);
        self.rpc.call(SelectionRpcSlot::Fetch, move |token| async move {
            let response = tokio::select! {
                biased;
                () = token.cancelled() => return SelectionRpcOutput::Fetched(Err(KytrixError::Closed)),
                result = source.wallet_selections(WalletChain::Ethereum) => result,
            };
            SelectionRpcOutput::Fetched(response.map(SelectionData::from_page))
        });
    }

    pub fn add_selection(&mut self, address: SmolStr) {
        let source = Arc::clone(&self.source);
        self.rpc.call(SelectionRpcSlot::Mutate, move |token| async move {
            let outcome = tokio::select! {
                biased;
                () = token.cancelled() => MutationOutcome::Rejected(KytrixError::Closed),
                outcome = source.add_wallet_selection(WalletChain::Ethereum, address.clone()) => outcome,
            };
            SelectionRpcOutput::Added {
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
                outcome = source.remove_wallet_selection(WalletChain::Ethereum, address.clone()) => outcome,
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
    rx: &watch::Receiver<Option<SessionEntitlements>>,
) -> Option<SessionLimitSnapshot> {
    rx.borrow().as_ref().map(|state| SessionLimitSnapshot {
        revision: state.revision,
        limit: extract_session_limit(state),
    })
}

async fn run_session_watch(
    source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<Option<SessionLimitSnapshot>, (), ()>,
    token: CancellationToken,
) {
    let mut rx = source.subscribe_entitlements();
    let mut last = rx
        .borrow_and_update()
        .as_ref()
        .map(|state| SessionLimitSnapshot {
            revision: state.revision,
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
                    revision: state.revision,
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
    source: Arc<dyn KytrixDataSource>,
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

    let subscription_result = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = source.subscribe_wallet_transfers(WalletChain::Ethereum) => result,
    };
    let mut stream = match subscription_result {
        Ok(stream) => stream,
        Err(error) => {
            let _ = sender
                .send_event(WalletStreamEvent::Failed(
                    EthereumWalletError::from_service(error),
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
                            .send_event(WalletStreamEvent::Failed(
                                EthereumWalletError::from_stream_closed(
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
                            .send_event(WalletStreamEvent::GapDetected)
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Some(StreamEvent::Item(transfer)) => {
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
    }
}

async fn handle_stream_state(
    state: StreamState,
    sender: &ChannelSender<WalletStreamEvent, (), ()>,
    published_active: &mut bool,
) -> bool {
    match state {
        StreamState::Connecting | StreamState::Reconnecting { .. } | StreamState::Resyncing => {
            if *published_active {
                *published_active = false;
                return sender
                    .send_event(WalletStreamEvent::Connecting)
                    .await
                    .is_ok();
            }
            true
        }
        StreamState::Live => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(WalletStreamEvent::Active).await.is_ok();
            }
            true
        }
        StreamState::Closed(reason) => {
            let _ = sender
                .send_event(WalletStreamEvent::Failed(
                    EthereumWalletError::from_stream_closed(reason),
                ))
                .await;
            false
        }
    }
}
