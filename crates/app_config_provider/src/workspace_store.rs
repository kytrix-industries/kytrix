use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use app_config::{paths::workspaces_file_path, workspace::WorkspacesDocument};
use parking_lot::Mutex;
use tempfile::NamedTempFile;
use thiserror::Error;
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

const MAX_BACKUP_ATTEMPTS: u32 = 1_000;
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(350);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRecovery {
    pub backup: Option<PathBuf>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceLoadOutcome {
    pub document: WorkspacesDocument,
    pub recovery: Option<WorkspaceRecovery>,
}

#[derive(Debug, Error)]
pub enum WorkspaceStoreError {
    #[error("workspaces directory could not be determined")]
    MissingDirectory,
    #[error("failed to read workspaces file `{path}`: {source}")]
    Read { path: PathBuf, source: io::Error },
    #[error("failed to parse workspaces file `{path}`: {source}")]
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("failed to serialize workspaces document: {0}")]
    Serialize(#[source] serde_json::Error),
    #[error("failed to write workspaces file `{path}`: {source}")]
    Write { path: PathBuf, source: io::Error },
    #[error("workspaces writer task stopped")]
    WriterClosed,
}

enum WriterCommand {
    Schedule(WorkspacesDocument),
    Flush(oneshot::Sender<Result<(), WorkspaceStoreError>>),
    Shutdown(oneshot::Sender<Result<(), WorkspaceStoreError>>),
}

pub struct WorkspaceStore {
    path: PathBuf,
    latest: Arc<Mutex<WorkspacesDocument>>,
    sender: mpsc::UnboundedSender<WriterCommand>,
    worker: Option<JoinHandle<()>>,
}

impl WorkspaceStore {
    pub fn open_default(
        runtime: &Handle,
        default_workspace_name: &str,
    ) -> Result<(Self, Option<WorkspaceRecovery>), WorkspaceStoreError> {
        let path = workspaces_file_path().ok_or(WorkspaceStoreError::MissingDirectory)?;
        Self::open_at(path, runtime, default_workspace_name, DEFAULT_DEBOUNCE)
    }

    pub fn open_at(
        path: PathBuf,
        runtime: &Handle,
        default_workspace_name: &str,
        debounce: Duration,
    ) -> Result<(Self, Option<WorkspaceRecovery>), WorkspaceStoreError> {
        let outcome = load_or_recover(&path, default_workspace_name)?;
        let document = outcome.document;
        let recovery = outcome.recovery;
        let latest = Arc::new(Mutex::new(document));
        let (sender, receiver) = mpsc::unbounded_channel();
        let worker_path = path.clone();
        let worker_runtime = runtime.clone();
        let worker = runtime.spawn(run_writer(worker_path, worker_runtime, receiver, debounce));
        Ok((
            Self {
                path,
                latest,
                sender,
                worker: Some(worker),
            },
            recovery,
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn current(&self) -> WorkspacesDocument {
        self.latest.lock().clone()
    }

    pub fn schedule_save(&self, document: WorkspacesDocument) -> Result<(), WorkspaceStoreError> {
        if let Err(err) = document.validate() {
            return Err(WorkspaceStoreError::Write {
                path: self.path.clone(),
                source: io::Error::new(io::ErrorKind::InvalidInput, err.to_string()),
            });
        }
        {
            let mut guard = self.latest.lock();
            if *guard == document {
                return Ok(());
            }
            *guard = document.clone();
        }
        self.sender
            .send(WriterCommand::Schedule(document))
            .map_err(|_| WorkspaceStoreError::WriterClosed)
    }

    pub async fn flush(&self) -> Result<(), WorkspaceStoreError> {
        let (tx, rx) = oneshot::channel();
        self.sender
            .send(WriterCommand::Flush(tx))
            .map_err(|_| WorkspaceStoreError::WriterClosed)?;
        rx.await.map_err(|_| WorkspaceStoreError::WriterClosed)?
    }

    pub async fn shutdown(mut self) -> Result<(), WorkspaceStoreError> {
        let (tx, rx) = oneshot::channel();
        let send_ok = self.sender.send(WriterCommand::Shutdown(tx)).is_ok();
        let result = if send_ok {
            rx.await.map_err(|_| WorkspaceStoreError::WriterClosed)?
        } else {
            Ok(())
        };
        if let Some(worker) = self.worker.take() {
            let _ = worker.await;
        }
        result
    }
}

impl Drop for WorkspaceStore {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
    }
}

pub fn load_or_recover(
    path: &Path,
    default_workspace_name: &str,
) -> Result<WorkspaceLoadOutcome, WorkspaceStoreError> {
    if !path.exists() {
        return Ok(WorkspaceLoadOutcome {
            document: WorkspacesDocument::single_default(default_workspace_name),
            recovery: None,
        });
    }
    let bytes = fs::read(path).map_err(|source| WorkspaceStoreError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    match serde_json::from_slice::<WorkspacesDocument>(&bytes) {
        Ok(doc) if !doc.entries.is_empty() => Ok(WorkspaceLoadOutcome {
            document: doc,
            recovery: None,
        }),
        Ok(_) => Ok(WorkspaceLoadOutcome {
            document: WorkspacesDocument::single_default(default_workspace_name),
            recovery: None,
        }),
        Err(err) => {
            let backup = backup_corrupt_file(path);
            let recovered = WorkspacesDocument::single_default(default_workspace_name);
            let _ = write_atomic(path, &recovered);
            Ok(WorkspaceLoadOutcome {
                document: recovered,
                recovery: Some(WorkspaceRecovery {
                    backup,
                    reason: err.to_string(),
                }),
            })
        }
    }
}

async fn run_writer(
    path: PathBuf,
    runtime: Handle,
    mut receiver: mpsc::UnboundedReceiver<WriterCommand>,
    debounce: Duration,
) {
    let mut pending: Option<WorkspacesDocument> = None;
    let sleep = tokio::time::sleep(debounce);
    tokio::pin!(sleep);
    let mut timer_armed = false;

    loop {
        tokio::select! {
            cmd = receiver.recv() => {
                match cmd {
                    Some(WriterCommand::Schedule(doc)) => {
                        pending = Some(doc);
                        sleep.as_mut().reset(tokio::time::Instant::now() + debounce);
                        timer_armed = true;
                    }
                    Some(WriterCommand::Flush(reply)) => {
                        timer_armed = false;
                        let result = if let Some(doc) = pending.take() {
                            write_atomic_async(&runtime, path.clone(), doc).await
                        } else {
                            Ok(())
                        };
                        let _ = reply.send(result);
                    }
                    Some(WriterCommand::Shutdown(reply)) => {
                        let result = if let Some(doc) = pending.take() {
                            write_atomic_async(&runtime, path.clone(), doc).await
                        } else {
                            Ok(())
                        };
                        let _ = reply.send(result);
                        break;
                    }
                    None => {
                        if let Some(doc) = pending.take() {
                            let _ = write_atomic_async(&runtime, path.clone(), doc).await;
                        }
                        break;
                    }
                }
            }
            () = &mut sleep, if timer_armed => {
                timer_armed = false;
                if let Some(doc) = pending.take()
                    && let Err(err) = write_atomic_async(&runtime, path.clone(), doc).await
                {
                    log::error!("failed to persist workspaces document: {err}");
                }
            }
        }
    }
}

async fn write_atomic_async(
    runtime: &Handle,
    path: PathBuf,
    document: WorkspacesDocument,
) -> Result<(), WorkspaceStoreError> {
    runtime
        .spawn_blocking(move || write_atomic(&path, &document))
        .await
        .map_err(|_| WorkspaceStoreError::WriterClosed)?
}

pub fn write_atomic(path: &Path, document: &WorkspacesDocument) -> Result<(), WorkspaceStoreError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| WorkspaceStoreError::Write {
            path: path.to_path_buf(),
            source,
        })?;
    }
    let payload = serde_json::to_vec_pretty(document).map_err(WorkspaceStoreError::Serialize)?;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = NamedTempFile::new_in(dir).map_err(|source| WorkspaceStoreError::Write {
        path: path.to_path_buf(),
        source,
    })?;
    temp.write_all(&payload)
        .map_err(|source| WorkspaceStoreError::Write {
            path: path.to_path_buf(),
            source,
        })?;
    temp.as_file()
        .sync_all()
        .map_err(|source| WorkspaceStoreError::Write {
            path: path.to_path_buf(),
            source,
        })?;
    temp.persist(path)
        .map_err(|err| WorkspaceStoreError::Write {
            path: path.to_path_buf(),
            source: err.error,
        })?;
    Ok(())
}

fn backup_corrupt_file(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    let stem = path.file_name()?.to_string_lossy();
    for attempt in 1..=MAX_BACKUP_ATTEMPTS {
        let candidate = parent.join(format!("{stem}.corrupt.{attempt}.bak"));
        if !candidate.exists() && fs::rename(path, &candidate).is_ok() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use app_config::workspace::{
        FollowGroup, InstrumentTabSpec, PaneSpec, SplitOrientation, SplitRatio, WorkspaceEntry,
        WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    };
    use smol_str::SmolStr;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn debounced_saves_coalesce_and_flush_atomically() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("build runtime");
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspaces.json");
        let handle = rt.handle().clone();
        let (store, recovery) = WorkspaceStore::open_at(
            path.clone(),
            &handle,
            "Workspace 1",
            Duration::from_millis(60),
        )
        .expect("open store");
        assert!(recovery.is_none());

        let mut last_doc = store.current();
        for idx in 1..=15 {
            let mut doc = last_doc.clone();
            doc.entries[0].name = SmolStr::new(format!("Desk {idx}"));
            store.schedule_save(doc.clone()).expect("schedule");
            last_doc = doc;
        }
        rt.block_on(store.flush()).expect("flush");
        let bytes = fs::read(&path).expect("read saved");
        let decoded: WorkspacesDocument = serde_json::from_slice(&bytes).expect("parse");
        assert_eq!(decoded, last_doc);
        assert_eq!(decoded.entries[0].name.as_str(), "Desk 15");

        rt.block_on(store.shutdown()).expect("shutdown");
    }

    #[test]
    fn corrupt_workspaces_backs_up_without_affecting_config_json() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("build runtime");
        let dir = tempdir().expect("tempdir");
        let config_path = dir.path().join("config.json");
        let workspaces_path = dir.path().join("workspaces.json");
        fs::write(&config_path, br#"{"keep":"credentials"}"#).expect("write config");
        fs::write(&workspaces_path, b"{not valid json").expect("write corrupt workspaces");

        let handle = rt.handle().clone();
        let (store, recovery) = WorkspaceStore::open_at(
            workspaces_path,
            &handle,
            "Workspace 1",
            Duration::from_millis(20),
        )
        .expect("recover store");

        let recovery = recovery.expect("corrupt file triggers recovery");
        assert!(recovery.backup.as_ref().is_some_and(|p| p.exists()));
        assert_eq!(
            fs::read_to_string(&config_path).expect("config intact"),
            r#"{"keep":"credentials"}"#
        );
        assert_eq!(store.current().entries.len(), 1);
        rt.block_on(store.shutdown()).expect("shutdown");
    }

    #[test]
    fn full_split_tabs_and_follow_group_persist_and_reload() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("build runtime");
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspaces.json");
        let handle = rt.handle().clone();
        let (store, _) = WorkspaceStore::open_at(
            path.clone(),
            &handle,
            "Workspace 1",
            Duration::from_millis(20),
        )
        .expect("open");

        let ws_id = WorkspaceId::new_static("ws-trading");
        let mut left =
            PaneSpec::tabbed_widget("kytrix.candlestick", vec![InstrumentTabSpec::empty()], 0);
        left.follow_group = Some(FollowGroup::GROUP_3);
        let right = PaneSpec::widget("kytrix.news", None);
        let doc = WorkspacesDocument {
            schema_version: 1,
            entries: vec![WorkspaceEntry {
                id: ws_id.clone(),
                name: SmolStr::new_static("Trading"),
                layout: WorkspaceLayout::Split {
                    orientation: SplitOrientation::Horizontal,
                    ratio: SplitRatio::new(0.6).expect("valid"),
                    head: Box::new(WorkspaceLayout::Pane { pane: left }),
                    tail: Box::new(WorkspaceLayout::Pane { pane: right }),
                },
            }],
            active: Some(ws_id),
        };

        store.schedule_save(doc.clone()).expect("save");
        rt.block_on(store.shutdown()).expect("shutdown");

        let reloaded = load_or_recover(&path, "Fallback").expect("reload");
        assert!(reloaded.recovery.is_none());
        assert_eq!(reloaded.document, doc);
    }
}
