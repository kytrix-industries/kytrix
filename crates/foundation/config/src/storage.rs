use std::{
    fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use arc_swap::ArcSwap;
use parking_lot::Mutex;
use serde::{Serialize, de::DeserializeOwned};
use smol_str::SmolStr;
use tempfile::NamedTempFile;
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::Instant,
};

use crate::error::ConfigError;

const MAX_CORRUPT_BACKUPS: u16 = 1000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryInfo {
    pub backup_path: PathBuf,
    pub reason: SmolStr,
}

pub fn save_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), ConfigError> {
    serde_json::to_vec_pretty(value)
        .map_err(ConfigError::Json)
        .and_then(|payload| save_atomic_payload(path, payload))
}

pub fn load_or_recover<T: Default + Serialize + DeserializeOwned>(
    path: &Path,
) -> Result<(T, Option<RecoveryInfo>), ConfigError> {
    read_optional_file(path).and_then(|maybe_bytes| match maybe_bytes {
        None => Ok((T::default(), None)),
        Some(bytes) => decode_or_recover(path, &bytes),
    })
}

fn decode_or_recover<T: Default + Serialize + DeserializeOwned>(
    path: &Path,
    bytes: &[u8],
) -> Result<(T, Option<RecoveryInfo>), ConfigError> {
    match serde_json::from_slice::<T>(bytes) {
        Ok(value) => Ok((value, None)),
        Err(err) => {
            let default_value = T::default();
            serde_json::to_vec_pretty(&default_value)
                .map_err(ConfigError::Json)
                .and_then(|payload| {
                    recover_corrupt_bytes(
                        path,
                        SmolStr::new(err.to_string()),
                        payload,
                        MAX_CORRUPT_BACKUPS,
                    )
                })
                .map(|info| (default_value, Some(info)))
        }
    }
}

fn read_optional_file(path: &Path) -> Result<Option<Vec<u8>>, ConfigError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn save_atomic_payload(path: &Path, mut payload: Vec<u8>) -> Result<(), ConfigError> {
    payload.push(b'\n');
    let parent = parent_dir(path);
    write_atomic_io(path, parent, &payload).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })
}

pub(crate) fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

fn write_atomic_io(path: &Path, parent: &Path, payload: &[u8]) -> io::Result<()> {
    fs::create_dir_all(parent)
        .and_then(|()| NamedTempFile::new_in(parent))
        .and_then(|mut tmp| {
            tmp.write_all(payload)
                .and_then(|()| tmp.as_file().sync_all())
                .and_then(|()| tmp.persist(path).map(|_| ()).map_err(|err| err.error))
        })
}

pub(crate) fn allocate_backup_path(path: &Path, max_attempts: u16) -> Result<PathBuf, ConfigError> {
    for index in 1..=max_attempts {
        let mut raw = path.as_os_str().to_os_string();
        raw.push(format!(".corrupt-{index}.bak"));
        let candidate = PathBuf::from(raw);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(ConfigError::Io {
        path: path.to_path_buf(),
        source: io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted corrupt backup slots",
        ),
    })
}

pub(crate) fn recover_corrupt_bytes(
    path: &Path,
    reason: SmolStr,
    default_payload: Vec<u8>,
    max_attempts: u16,
) -> Result<RecoveryInfo, ConfigError> {
    let backup_path = allocate_backup_path(path, max_attempts)?;
    fs::rename(path, &backup_path).map_err(|source| ConfigError::Io {
        path: backup_path.clone(),
        source,
    })?;
    save_atomic_payload(path, default_payload).map(|()| RecoveryInfo {
        backup_path,
        reason,
    })
}

enum StoreCommand<T> {
    Schedule(Arc<T>),
    Flush(oneshot::Sender<Result<(), ConfigError>>),
    Shutdown(oneshot::Sender<Result<(), ConfigError>>),
}

pub struct DebouncedJsonStore<T> {
    path: PathBuf,
    current: Arc<ArcSwap<T>>,
    cmd_tx: mpsc::UnboundedSender<StoreCommand<T>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl<T> DebouncedJsonStore<T>
where
    T: Clone + PartialEq + Serialize + Send + Sync + 'static,
{
    pub fn new(path: PathBuf, initial: T, debounce: Duration, handle: &Handle) -> Self {
        let shared = Arc::new(initial);
        let current = Arc::new(ArcSwap::from(Arc::clone(&shared)));
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let worker = handle.spawn(run_debounced_worker(path.clone(), debounce, shared, cmd_rx));
        Self {
            path,
            current,
            cmd_tx,
            worker: Mutex::new(Some(worker)),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn current(&self) -> Arc<T> {
        self.current.load_full()
    }

    pub fn schedule(&self, value: T) -> Result<(), ConfigError> {
        let shared = Arc::new(value);
        self.cmd_tx
            .send(StoreCommand::Schedule(Arc::clone(&shared)))
            .map_err(|_| ConfigError::Closed)?;
        self.current.store(shared);
        Ok(())
    }

    pub async fn flush(&self) -> Result<(), ConfigError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(StoreCommand::Flush(reply_tx))
            .map_err(|_| ConfigError::Closed)?;
        reply_rx.await.unwrap_or(Err(ConfigError::Closed))
    }

    pub async fn shutdown(&self) -> Result<(), ConfigError> {
        let Some(handle) = self.worker.lock().take() else {
            return Err(ConfigError::Closed);
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        let _ = self.cmd_tx.send(StoreCommand::Shutdown(reply_tx));
        let result = reply_rx.await.unwrap_or(Err(ConfigError::Closed));
        let _ = handle.await;
        result
    }
}

impl<T> fmt::Debug for DebouncedJsonStore<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DebouncedJsonStore")
            .field("path", &self.path)
            .finish()
    }
}

async fn run_debounced_worker<T>(
    path: PathBuf,
    debounce: Duration,
    mut last_saved: Arc<T>,
    mut rx: mpsc::UnboundedReceiver<StoreCommand<T>>,
) where
    T: Clone + PartialEq + Serialize + Send + Sync + 'static,
{
    let mut pending: Option<(Arc<T>, Instant)> = None;

    loop {
        let next_cmd = match pending.take() {
            Some((next, until)) => match tokio::time::timeout_at(until, rx.recv()).await {
                Ok(cmd) => {
                    pending = Some((next, until));
                    cmd
                }
                Err(_) => {
                    if let Err(err) = persist_value(&path, &mut last_saved, next) {
                        log::warn!("debounced save failed for {}: {err}", path.display());
                    }
                    continue;
                }
            },
            None => rx.recv().await,
        };

        match next_cmd {
            Some(StoreCommand::Schedule(next)) => {
                if *next == *last_saved {
                    pending = None;
                } else {
                    pending = Some((next, Instant::now() + debounce));
                }
            }
            Some(StoreCommand::Flush(reply)) => {
                let result = flush_pending(&path, &mut last_saved, &mut pending);
                let _ = reply.send(result);
            }
            Some(StoreCommand::Shutdown(reply)) => {
                let result = flush_pending(&path, &mut last_saved, &mut pending);
                let _ = reply.send(result);
                break;
            }
            None => {
                let _ = flush_pending(&path, &mut last_saved, &mut pending);
                break;
            }
        }
    }
}

fn flush_pending<T: Serialize>(
    path: &Path,
    last_saved: &mut Arc<T>,
    pending: &mut Option<(Arc<T>, Instant)>,
) -> Result<(), ConfigError> {
    match pending.take() {
        Some((next, _)) => persist_value(path, last_saved, next),
        None => Ok(()),
    }
}

fn persist_value<T: Serialize>(
    path: &Path,
    last_saved: &mut Arc<T>,
    next: Arc<T>,
) -> Result<(), ConfigError> {
    save_atomic(path, next.as_ref())?;
    *last_saved = next;
    Ok(())
}
