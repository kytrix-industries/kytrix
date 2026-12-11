use std::{
    future::Future,
    hash::Hash,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use parking_lot::Mutex;
use tokio::{runtime::Handle, sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use ui_core::platform::types::Dispatcher;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamEpoch(u64);

impl StreamEpoch {
    pub const ZERO: Self = Self(0);

    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug)]
pub struct CausalEvent<E> {
    pub epoch: StreamEpoch,
    pub payload: E,
}

struct WakeGate {
    dirty: AtomicBool,
    dispatcher: Dispatcher,
}

impl WakeGate {
    fn new(dispatcher: Dispatcher) -> Self {
        Self {
            dirty: AtomicBool::new(false),
            dispatcher,
        }
    }

    fn mark_dirty_and_wake(&self) {
        if !self.dirty.swap(true, Ordering::AcqRel) {
            self.dispatcher.wake();
        }
    }

    fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }
}

struct LatestSlotEntry<V> {
    epoch: StreamEpoch,
    sequence: u64,
    value: V,
}

pub struct LatestSlot<K, V> {
    inner: Arc<Mutex<AHashMap<K, LatestSlotEntry<V>>>>,
    gate: Arc<WakeGate>,
}

impl<K, V> Clone for LatestSlot<K, V> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            gate: Arc::clone(&self.gate),
        }
    }
}

impl<K: Eq + Hash, V> LatestSlot<K, V> {
    pub fn publish(&self, key: K, epoch: StreamEpoch, sequence: u64, value: V) {
        let mut guard = self.inner.lock();
        let should_replace = match guard.get(&key) {
            None => true,
            Some(cur) => epoch > cur.epoch || (epoch == cur.epoch && sequence >= cur.sequence),
        };
        if should_replace {
            guard.insert(
                key,
                LatestSlotEntry {
                    epoch,
                    sequence,
                    value,
                },
            );
            drop(guard);
            self.gate.mark_dirty_and_wake();
        }
    }

    pub fn take_matching(&self, min_epoch: StreamEpoch) -> Vec<(K, StreamEpoch, V)> {
        let mut guard = self.inner.lock();
        if guard.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(guard.len());
        for (key, entry) in guard.drain() {
            if entry.epoch >= min_epoch {
                out.push((key, entry.epoch, entry.value));
            }
        }
        out
    }

    pub fn clear(&self) {
        self.inner.lock().clear();
    }
}

pub struct ChannelSender<E, K = (), V = ()> {
    tx: mpsc::Sender<CausalEvent<E>>,
    latest: LatestSlot<K, V>,
    gate: Arc<WakeGate>,
    epoch: StreamEpoch,
    seq: Arc<AtomicU64>,
}

impl<E, K, V> Clone for ChannelSender<E, K, V> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            latest: self.latest.clone(),
            gate: Arc::clone(&self.gate),
            epoch: self.epoch,
            seq: Arc::clone(&self.seq),
        }
    }
}

impl<E, K: Eq + Hash, V> ChannelSender<E, K, V> {
    pub const fn epoch(&self) -> StreamEpoch {
        self.epoch
    }

    pub async fn send_event(
        &self,
        payload: E,
    ) -> Result<(), mpsc::error::SendError<CausalEvent<E>>> {
        self.tx
            .send(CausalEvent {
                epoch: self.epoch,
                payload,
            })
            .await?;
        self.gate.mark_dirty_and_wake();
        Ok(())
    }

    pub fn try_send_event(
        &self,
        payload: E,
    ) -> Result<(), mpsc::error::TrySendError<CausalEvent<E>>> {
        self.tx.try_send(CausalEvent {
            epoch: self.epoch,
            payload,
        })?;
        self.gate.mark_dirty_and_wake();
        Ok(())
    }

    pub fn publish_latest(&self, key: K, value: V) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        self.latest.publish(key, self.epoch, seq, value);
    }
}

pub struct WidgetChannel<E, K = (), V = ()> {
    tx: mpsc::Sender<CausalEvent<E>>,
    rx: mpsc::Receiver<CausalEvent<E>>,
    latest: LatestSlot<K, V>,
    gate: Arc<WakeGate>,
    current_epoch: StreamEpoch,
}

impl<E, K: Eq + Hash, V> WidgetChannel<E, K, V> {
    pub fn new(capacity: usize, dispatcher: Dispatcher) -> Self {
        let cap = capacity.max(1);
        let (tx, rx) = mpsc::channel(cap);
        let gate = Arc::new(WakeGate::new(dispatcher));
        let latest = LatestSlot {
            inner: Arc::new(Mutex::new(AHashMap::with_capacity(4))),
            gate: Arc::clone(&gate),
        };
        Self {
            tx,
            rx,
            latest,
            gate,
            current_epoch: StreamEpoch::new(1),
        }
    }

    pub const fn epoch(&self) -> StreamEpoch {
        self.current_epoch
    }

    pub fn advance_epoch(&mut self) -> StreamEpoch {
        self.current_epoch = StreamEpoch::new(self.current_epoch.get().wrapping_add(1).max(1));
        self.latest.clear();
        while self.rx.try_recv().is_ok() {}
        self.current_epoch
    }

    pub fn sender(&self) -> ChannelSender<E, K, V> {
        ChannelSender {
            tx: self.tx.clone(),
            latest: self.latest.clone(),
            gate: Arc::clone(&self.gate),
            epoch: self.current_epoch,
            seq: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn sender_for_epoch(&self, epoch: StreamEpoch) -> ChannelSender<E, K, V> {
        ChannelSender {
            tx: self.tx.clone(),
            latest: self.latest.clone(),
            gate: Arc::clone(&self.gate),
            epoch,
            seq: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn has_pending(&self) -> bool {
        self.gate.is_dirty()
    }

    pub fn drain_events(&mut self) -> Vec<E> {
        let _ = self.gate.take_dirty();
        let mut out = Vec::new();
        while let Ok(item) = self.rx.try_recv() {
            if item.epoch == self.current_epoch {
                out.push(item.payload);
            }
        }
        out
    }

    pub fn drain_events_all_epochs(&mut self) -> Vec<CausalEvent<E>> {
        let _ = self.gate.take_dirty();
        let mut out = Vec::new();
        while let Ok(item) = self.rx.try_recv() {
            out.push(item);
        }
        out
    }

    pub fn take_latest(&self) -> Vec<(K, V)> {
        let _ = self.gate.take_dirty();
        self.latest
            .take_matching(self.current_epoch)
            .into_iter()
            .filter_map(|(k, epoch, v)| (epoch == self.current_epoch).then_some((k, v)))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RpcRequestId(u64);

impl RpcRequestId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

pub struct RpcCompletion<Slot, Out> {
    pub slot: Slot,
    pub request_id: RpcRequestId,
    pub result: Out,
}

struct ActiveRpc {
    request_id: RpcRequestId,
    token: CancellationToken,
    handle: JoinHandle<()>,
}

pub struct KeyedRpcRunner<Slot, Out> {
    runtime: Handle,
    gate: Arc<WakeGate>,
    next_id: u64,
    active: AHashMap<Slot, ActiveRpc>,
    tx: mpsc::UnboundedSender<RpcCompletion<Slot, Out>>,
    rx: mpsc::UnboundedReceiver<RpcCompletion<Slot, Out>>,
}

impl<Slot: Clone + Eq + Hash + Send + 'static, Out: Send + 'static> KeyedRpcRunner<Slot, Out> {
    pub fn new(runtime: Handle, dispatcher: Dispatcher) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            runtime,
            gate: Arc::new(WakeGate::new(dispatcher)),
            next_id: 1,
            active: AHashMap::with_capacity(4),
            tx,
            rx,
        }
    }

    pub fn call<F, Fut>(&mut self, slot: Slot, task: F) -> RpcRequestId
    where
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = Out> + Send + 'static,
    {
        if let Some(prev) = self.active.remove(&slot) {
            prev.token.cancel();
            prev.handle.abort();
        }
        let request_id = RpcRequestId::new(self.next_id);
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let token = CancellationToken::new();
        let child_token = token.clone();
        let tx = self.tx.clone();
        let gate = Arc::clone(&self.gate);
        let slot_for_task = slot.clone();
        let handle = self.runtime.spawn(async move {
            let result = task(child_token.clone()).await;
            if !child_token.is_cancelled() {
                let _ = tx.send(RpcCompletion {
                    slot: slot_for_task,
                    request_id,
                    result,
                });
                gate.mark_dirty_and_wake();
            }
        });
        self.active.insert(
            slot,
            ActiveRpc {
                request_id,
                token,
                handle,
            },
        );
        request_id
    }

    pub fn cancel_slot(&mut self, slot: &Slot) -> bool {
        if let Some(prev) = self.active.remove(slot) {
            prev.token.cancel();
            prev.handle.abort();
            true
        } else {
            false
        }
    }

    pub fn cancel_all(&mut self) {
        for (_, prev) in self.active.drain() {
            prev.token.cancel();
            prev.handle.abort();
        }
    }

    pub fn is_in_flight(&self, slot: &Slot) -> bool {
        self.active.contains_key(slot)
    }

    pub fn in_flight_count(&self) -> usize {
        self.active.len()
    }

    pub fn drain(&mut self) -> Vec<RpcCompletion<Slot, Out>> {
        let _ = self.gate.take_dirty();
        let mut out = Vec::new();
        while let Ok(item) = self.rx.try_recv() {
            let matches_active = self
                .active
                .get(&item.slot)
                .is_some_and(|a| a.request_id == item.request_id);
            if matches_active {
                self.active.remove(&item.slot);
                out.push(item);
            }
        }
        out
    }
}

impl<Slot, Out> Drop for KeyedRpcRunner<Slot, Out> {
    fn drop(&mut self) {
        for (_, prev) in self.active.drain() {
            prev.token.cancel();
            prev.handle.abort();
        }
    }
}

struct ManagedStream {
    epoch: StreamEpoch,
    token: CancellationToken,
    handle: JoinHandle<()>,
}

pub struct StreamScope<K> {
    runtime: Handle,
    root_token: CancellationToken,
    next_epoch: u64,
    active: AHashMap<K, ManagedStream>,
    graceful_timeout: Duration,
}

impl<K: Clone + Eq + Hash + Send + 'static> StreamScope<K> {
    pub fn new(runtime: Handle) -> Self {
        Self {
            runtime,
            root_token: CancellationToken::new(),
            next_epoch: 1,
            active: AHashMap::with_capacity(4),
            graceful_timeout: Duration::from_millis(200),
        }
    }

    pub fn with_graceful_timeout(mut self, timeout: Duration) -> Self {
        self.graceful_timeout = timeout;
        self
    }

    pub fn start_or_replace<F, Fut>(&mut self, key: K, task: F) -> StreamEpoch
    where
        F: FnOnce(StreamEpoch, CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.reap_finished();
        self.stop(&key);

        let epoch = StreamEpoch::new(self.next_epoch);
        self.next_epoch = self.next_epoch.wrapping_add(1).max(1);
        let token = self.root_token.child_token();
        let task_token = token.clone();
        let handle = self.runtime.spawn(async move {
            task(epoch, task_token).await;
        });
        self.active.insert(
            key,
            ManagedStream {
                epoch,
                token,
                handle,
            },
        );
        epoch
    }

    pub fn stop(&mut self, key: &K) -> bool {
        let Some(stream) = self.active.remove(key) else {
            return false;
        };
        stream.token.cancel();
        let timeout = self.graceful_timeout;
        let handle = stream.handle;
        self.runtime.spawn(async move {
            let abort_handle = handle.abort_handle();
            if tokio::time::timeout(timeout, handle).await.is_err() {
                abort_handle.abort();
            }
        });
        true
    }

    pub fn stop_all(&mut self) {
        let timeout = self.graceful_timeout;
        let streams: Vec<ManagedStream> = self.active.drain().map(|(_, s)| s).collect();
        for stream in streams {
            stream.token.cancel();
            let handle = stream.handle;
            self.runtime.spawn(async move {
                let abort_handle = handle.abort_handle();
                if tokio::time::timeout(timeout, handle).await.is_err() {
                    abort_handle.abort();
                }
            });
        }
    }

    pub async fn shutdown(mut self) {
        self.root_token.cancel();
        let timeout = self.graceful_timeout;
        let streams: Vec<ManagedStream> = self.active.drain().map(|(_, s)| s).collect();
        for stream in streams {
            stream.token.cancel();
            let abort_handle = stream.handle.abort_handle();
            if tokio::time::timeout(timeout, stream.handle).await.is_err() {
                abort_handle.abort();
            }
        }
    }

    pub fn is_active(&mut self, key: &K) -> bool {
        self.reap_finished();
        self.active.contains_key(key)
    }

    pub fn active_count(&mut self) -> usize {
        self.reap_finished();
        self.active.len()
    }

    pub fn epoch_of(&self, key: &K) -> Option<StreamEpoch> {
        self.active
            .get(key)
            .filter(|s| !s.handle.is_finished())
            .map(|s| s.epoch)
    }

    fn reap_finished(&mut self) {
        self.active.retain(|_, s| !s.handle.is_finished());
    }
}

impl<K> Drop for StreamScope<K> {
    fn drop(&mut self) {
        self.root_token.cancel();
        let timeout = self.graceful_timeout;
        for (_, stream) in self.active.drain() {
            stream.token.cancel();
            let handle = stream.handle;
            self.runtime.spawn(async move {
                let abort_handle = handle.abort_handle();
                if tokio::time::timeout(timeout, handle).await.is_err() {
                    abort_handle.abort();
                }
            });
        }
    }
}
