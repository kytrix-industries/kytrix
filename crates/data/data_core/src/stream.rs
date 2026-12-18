use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::error::LocalizedError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamCloseReason {
    Completed,
    Cancelled,
    Disconnected,
    Authentication,
    EntitlementRequired,
    RouteChanged,
    ResyncFailed,
    Protocol,
    ServiceClosed,
}

impl LocalizedError for StreamCloseReason {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::Completed => "error.stream.completed",
            Self::Cancelled => "error.stream.cancelled",
            Self::Disconnected => "error.stream.disconnected",
            Self::Authentication => "error.stream.authentication",
            Self::EntitlementRequired => "error.stream.entitlement_required",
            Self::RouteChanged => "error.stream.route_changed",
            Self::ResyncFailed => "error.stream.resync_failed",
            Self::Protocol => "error.stream.protocol",
            Self::ServiceClosed => "error.stream.service_closed",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamState {
    Connecting,
    Live,
    Reconnecting { attempt: u32 },
    Resyncing,
    Closed(StreamCloseReason),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StreamEvent<T> {
    Item(T),
    GapDetected,
    Status(StreamState),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PushOutcome {
    Delivered,
    BackpressureGap,
    Closed,
}

pub struct StreamProducer<T> {
    tx: mpsc::Sender<T>,
    state_tx: watch::Sender<StreamState>,
    gap_pending: Arc<AtomicBool>,
    cancel: CancellationToken,
}

impl<T> StreamProducer<T> {
    pub fn set_state(&self, state: StreamState) {
        let _ = self.state_tx.send(state);
    }

    pub fn try_push(&self, item: T) -> PushOutcome {
        if self.cancel.is_cancelled() {
            return PushOutcome::Closed;
        }
        match self.tx.try_send(item) {
            Ok(()) => PushOutcome::Delivered,
            Err(_) => {
                self.mark_gap();
                PushOutcome::BackpressureGap
            }
        }
    }

    pub fn mark_gap(&self) {
        self.state_tx.send_if_modified(|state| {
            *state = StreamState::Resyncing;
            self.gap_pending.store(true, Ordering::Release);
            true
        });
    }

    pub fn close(self, reason: StreamCloseReason) {
        let _ = self.state_tx.send(StreamState::Closed(reason));
        self.cancel.cancel();
    }

    pub fn is_closed(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }
}

pub struct DataStream<T> {
    rx: mpsc::Receiver<T>,
    state_rx: watch::Receiver<StreamState>,
    state_closed: bool,
    pending_status: Option<StreamState>,
    gap_pending: Arc<AtomicBool>,
    cancel: CancellationToken,
}

impl<T> DataStream<T> {
    pub fn state(&self) -> StreamState {
        *self.state_rx.borrow()
    }

    pub fn subscribe_state(&self) -> watch::Receiver<StreamState> {
        self.state_rx.clone()
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub async fn recv(&mut self) -> Option<StreamEvent<T>> {
        if self.gap_pending.swap(false, Ordering::AcqRel) {
            let state = *self.state_rx.borrow_and_update();
            self.pending_status = (state != StreamState::Resyncing).then_some(state);
            return Some(StreamEvent::GapDetected);
        }
        if let Some(state) = self.pending_status.take() {
            return Some(StreamEvent::Status(state));
        }
        tokio::select! {
            biased;
            changed = self.state_rx.changed(), if !self.state_closed => {
                match changed {
                    Ok(()) => {
                        let state = *self.state_rx.borrow_and_update();
                        if self.gap_pending.swap(false, Ordering::AcqRel) {
                            self.pending_status = (state != StreamState::Resyncing).then_some(state);
                            Some(StreamEvent::GapDetected)
                        } else {
                            Some(StreamEvent::Status(state))
                        }
                    }
                    Err(_) => {
                        self.state_closed = true;
                        self.rx.recv().await.map(StreamEvent::Item)
                    }
                }
            }
            item = self.rx.recv() => item.map(StreamEvent::Item),
        }
    }
}

impl<T> Drop for DataStream<T> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub fn data_stream_channel<T>(capacity: usize) -> (StreamProducer<T>, DataStream<T>) {
    let (tx, rx) = mpsc::channel(capacity.max(1));
    let (state_tx, state_rx) = watch::channel(StreamState::Connecting);
    let gap_pending = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    (
        StreamProducer {
            tx,
            state_tx,
            gap_pending: Arc::clone(&gap_pending),
            cancel: cancel.clone(),
        },
        DataStream {
            rx,
            state_rx,
            state_closed: false,
            pending_status: None,
            gap_pending,
            cancel,
        },
    )
}
