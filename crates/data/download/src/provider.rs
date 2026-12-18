use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use ahash::AHashMap;
use data_core::download::{
    BoxFuture, DownloadFailure, DownloadId, DownloadManager, DownloadRequest, DownloadStatus,
    DownloadTask,
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::watch, time::MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use transport::hub::TransportHub;

use crate::{
    fetch::{TransferProgress, execute_download},
    partial::partial_path,
};

const DEFAULT_PROGRESS_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
enum ActiveIntent {
    Running,
    Pausing,
    Deleting,
}

enum TaskPhase {
    Active {
        cancel: CancellationToken,
        done: watch::Receiver<bool>,
        intent: ActiveIntent,
    },
    Paused,
    Deleting,
    Completed,
    Failed(DownloadFailure),
}

impl TaskPhase {
    fn status(&self) -> DownloadStatus {
        match self {
            Self::Active {
                intent: ActiveIntent::Running,
                ..
            } => DownloadStatus::Downloading,
            Self::Active {
                intent: ActiveIntent::Pausing,
                ..
            } => DownloadStatus::Pausing,
            Self::Active {
                intent: ActiveIntent::Deleting,
                ..
            }
            | Self::Deleting => DownloadStatus::Deleting,
            Self::Paused => DownloadStatus::Paused,
            Self::Completed => DownloadStatus::Completed,
            Self::Failed(failure) => DownloadStatus::Failed(*failure),
        }
    }
}

struct ManagedTask {
    seq: u64,
    request: DownloadRequest,
    partial: PathBuf,
    phase: TaskPhase,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    mb_per_second: f32,
    validator: Option<SmolStr>,
}

impl ManagedTask {
    fn to_task(&self) -> DownloadTask {
        DownloadTask {
            id: self.request.id,
            url: self.request.url.clone(),
            destination: self.request.destination.clone(),
            status: self.phase.status(),
            downloaded_bytes: self.downloaded_bytes,
            total_bytes: self.total_bytes,
            mb_per_second: self.mb_per_second,
        }
    }
}

struct TaskRegistry {
    next_seq: u64,
    entries: AHashMap<DownloadId, ManagedTask>,
}

pub(crate) struct ProviderInner {
    runtime: Handle,
    transport: Arc<TransportHub>,
    progress_interval: Duration,
    root_cancel: CancellationToken,
    registry: Mutex<TaskRegistry>,
    watch_tx: watch::Sender<Arc<[DownloadTask]>>,
}

impl ProviderInner {
    fn publish_locked(&self, registry: &TaskRegistry) {
        let mut ordered: Vec<(u64, DownloadTask)> = Vec::with_capacity(registry.entries.len());
        for entry in registry.entries.values() {
            ordered.push((entry.seq, entry.to_task()));
        }
        ordered.sort_unstable_by_key(|(seq, _)| *seq);
        let snapshot: Arc<[DownloadTask]> = ordered.into_iter().map(|(_, task)| task).collect();
        self.watch_tx.send_replace(snapshot);
    }

    fn spawn_run(inner: &Arc<Self>, entry: &mut ManagedTask) {
        let run_cancel = inner.root_cancel.child_token();
        let (done_tx, done_rx) = watch::channel(false);
        entry.phase = TaskPhase::Active {
            cancel: run_cancel.clone(),
            done: done_rx,
            intent: ActiveIntent::Running,
        };
        entry.mb_per_second = 0.0;

        let request = entry.request.clone();
        let progress = Arc::new(TransferProgress::new(
            entry.downloaded_bytes,
            entry.total_bytes,
            entry.validator.clone(),
        ));
        let worker_inner = Arc::clone(inner);
        inner.runtime.spawn(async move {
            run_download_worker(worker_inner, request, progress, run_cancel, done_tx).await;
        });
    }

    pub(crate) fn update_progress(
        &self,
        id: DownloadId,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        mb_per_second: f32,
    ) {
        let mut registry = self.registry.lock();
        if let Some(entry) = registry.entries.get_mut(&id)
            && matches!(
                entry.phase,
                TaskPhase::Active {
                    intent: ActiveIntent::Running,
                    ..
                }
            )
        {
            entry.downloaded_bytes = downloaded_bytes;
            entry.total_bytes = total_bytes;
            entry.mb_per_second = mb_per_second;
            self.publish_locked(&registry);
        }
    }

    pub(crate) fn finish_run(
        &self,
        id: DownloadId,
        progress: &TransferProgress,
        outcome: Result<(), DownloadFailure>,
    ) {
        let mut registry = self.registry.lock();
        if let Some(entry) = registry.entries.get_mut(&id)
            && let TaskPhase::Active { intent, .. } = entry.phase
        {
            entry.downloaded_bytes = progress.downloaded();
            entry.total_bytes = progress.total();
            entry.validator = progress.validator();
            entry.mb_per_second = 0.0;
            entry.phase = match (intent, outcome) {
                (ActiveIntent::Deleting, _) => TaskPhase::Deleting,
                (_, Ok(())) => TaskPhase::Completed,
                (ActiveIntent::Pausing, Err(DownloadFailure::Cancelled)) => TaskPhase::Paused,
                (_, Err(failure)) => TaskPhase::Failed(failure),
            };
            self.publish_locked(&registry);
        }
    }
}

pub struct DownloadProvider {
    inner: Arc<ProviderInner>,
}

impl DownloadProvider {
    #[cfg(test)]
    pub(crate) fn inner(&self) -> &Arc<ProviderInner> {
        &self.inner
    }

    pub fn new(runtime: Handle, transport: Arc<TransportHub>) -> Self {
        Self::with_progress_interval(runtime, transport, DEFAULT_PROGRESS_INTERVAL)
    }

    pub fn with_progress_interval(
        runtime: Handle,
        transport: Arc<TransportHub>,
        progress_interval: Duration,
    ) -> Self {
        let (watch_tx, _) = watch::channel(Arc::from([]));
        let root_cancel = transport.lifecycle().token().child_token();
        let inner = Arc::new(ProviderInner {
            runtime,
            transport,
            progress_interval: progress_interval.max(Duration::from_millis(1)),
            root_cancel,
            registry: Mutex::new(TaskRegistry {
                next_seq: 0,
                entries: AHashMap::new(),
            }),
            watch_tx,
        });
        Self { inner }
    }
}

impl Drop for DownloadProvider {
    fn drop(&mut self) {
        self.inner.root_cancel.cancel();
    }
}

impl DownloadManager for DownloadProvider {
    fn enqueue(&self, request: DownloadRequest) -> BoxFuture<'_, Result<(), DownloadFailure>> {
        Box::pin(async move {
            let partial =
                partial_path(&request.destination).ok_or(DownloadFailure::InvalidDestination)?;
            let mut registry = self.inner.registry.lock();
            if registry.entries.contains_key(&request.id) {
                return Err(DownloadFailure::DuplicateId);
            }
            let seq = registry.next_seq;
            registry.next_seq += 1;
            let id = request.id;
            let total_bytes = request.expected_size;
            let mut entry = ManagedTask {
                seq,
                request,
                partial,
                phase: TaskPhase::Paused,
                downloaded_bytes: 0,
                total_bytes,
                mb_per_second: 0.0,
                validator: None,
            };
            ProviderInner::spawn_run(&self.inner, &mut entry);
            registry.entries.insert(id, entry);
            self.inner.publish_locked(&registry);
            Ok(())
        })
    }

    fn pause(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let (cancel, mut done) = {
                let mut registry = self.inner.registry.lock();
                let Some(entry) = registry.entries.get_mut(&id) else {
                    return;
                };
                match &mut entry.phase {
                    TaskPhase::Active {
                        cancel,
                        done,
                        intent,
                    } => {
                        let target = (cancel.clone(), done.clone());
                        match intent {
                            ActiveIntent::Running => {
                                *intent = ActiveIntent::Pausing;
                                entry.mb_per_second = 0.0;
                                self.inner.publish_locked(&registry);
                            }
                            ActiveIntent::Pausing => {}
                            ActiveIntent::Deleting => return,
                        }
                        target
                    }
                    _ => return,
                }
            };
            cancel.cancel();
            let _ = done.wait_for(|finished| *finished).await;
        })
    }

    fn resume(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let mut registry = self.inner.registry.lock();
            let Some(entry) = registry.entries.get_mut(&id) else {
                return;
            };
            if !matches!(entry.phase, TaskPhase::Paused | TaskPhase::Failed(_)) {
                return;
            }
            ProviderInner::spawn_run(&self.inner, entry);
            self.inner.publish_locked(&registry);
        })
    }

    fn delete(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let (wait_target, destination, partial) = {
                let mut registry = self.inner.registry.lock();
                let Some(entry) = registry.entries.get_mut(&id) else {
                    return;
                };
                let destination = entry.request.destination.clone();
                let partial = entry.partial.clone();
                let wait_target = match &mut entry.phase {
                    TaskPhase::Active {
                        cancel,
                        done,
                        intent,
                    } => {
                        *intent = ActiveIntent::Deleting;
                        entry.mb_per_second = 0.0;
                        Some((cancel.clone(), done.clone()))
                    }
                    phase => {
                        *phase = TaskPhase::Deleting;
                        entry.mb_per_second = 0.0;
                        None
                    }
                };
                self.inner.publish_locked(&registry);
                (wait_target, destination, partial)
            };

            if let Some((cancel, mut done)) = wait_target {
                cancel.cancel();
                let _ = done.wait_for(|finished| *finished).await;
            }

            let _ = tokio::fs::remove_file(&partial).await;
            let _ = tokio::fs::remove_file(&destination).await;

            let mut registry = self.inner.registry.lock();
            registry.entries.remove(&id);
            self.inner.publish_locked(&registry);
        })
    }

    fn tasks(&self) -> Vec<DownloadTask> {
        self.inner.watch_tx.borrow().to_vec()
    }

    fn subscribe(&self) -> watch::Receiver<Arc<[DownloadTask]>> {
        self.inner.watch_tx.subscribe()
    }
}

async fn run_download_worker(
    inner: Arc<ProviderInner>,
    request: DownloadRequest,
    progress: Arc<TransferProgress>,
    run_cancel: CancellationToken,
    done_tx: watch::Sender<bool>,
) {
    let download_cancel = run_cancel.child_token();
    let ticker_cancel = run_cancel.child_token();
    let ticker_handle = {
        let ticker_inner = Arc::clone(&inner);
        let ticker_progress = Arc::clone(&progress);
        let id = request.id;
        let cancel = ticker_cancel.clone();
        inner.runtime.spawn(async move {
            run_progress_ticker(ticker_inner, id, ticker_progress, cancel).await;
        })
    };

    let outcome = execute_download(&inner.transport, &request, &progress, &download_cancel).await;

    ticker_cancel.cancel();
    let _ = ticker_handle.await;

    inner.finish_run(request.id, &progress, outcome);
    let _ = done_tx.send(true);
}

async fn run_progress_ticker(
    inner: Arc<ProviderInner>,
    id: DownloadId,
    progress: Arc<TransferProgress>,
    cancel: CancellationToken,
) {
    let interval = inner.progress_interval;
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_bytes = progress.downloaded();
    let mut last_tick = Instant::now();

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            _ = ticker.tick() => {
                let now = Instant::now();
                let current = progress.downloaded();
                let total = progress.total();
                let speed = compute_mb_per_second(
                    last_bytes,
                    current,
                    now.saturating_duration_since(last_tick),
                );
                last_bytes = current;
                last_tick = now;
                inner.update_progress(id, current, total, speed);
            }
        }
    }
}

pub(crate) fn compute_mb_per_second(prev_bytes: u64, curr_bytes: u64, elapsed: Duration) -> f32 {
    let secs = elapsed.as_secs_f64();
    if secs <= 0.0 || curr_bytes <= prev_bytes {
        return 0.0;
    }
    let delta = (curr_bytes - prev_bytes) as f64;
    (delta / (1024.0 * 1024.0) / secs) as f32
}
