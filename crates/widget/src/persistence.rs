use std::{
    borrow::Borrow,
    collections::BTreeMap,
    fmt, fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use market_model::InstrumentSelection;
use parking_lot::Mutex;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{DeserializeOwned, Error as _},
};
use smol_str::{SmolStr, format_smolstr};
use tempfile::NamedTempFile;
use thiserror::Error;
use tokio::{
    runtime::Handle,
    sync::{Notify, oneshot},
    task::JoinHandle,
};
use uuid::Uuid;

pub const WORKSPACES_SCHEMA_VERSION: u32 = 1;
const MAX_WORKSPACE_NAME_CHARS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WidgetConfigSchemaVersion(u16);

impl WidgetConfigSchemaVersion {
    pub const V1: Self = Self(1);

    pub const fn new(version: u16) -> Self {
        Self(version)
    }

    pub const fn get(self) -> u16 {
        self.0
    }
}

pub trait WidgetConfig: Serialize + DeserializeOwned + Default + Clone + 'static {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion;
}

impl WidgetConfig for () {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionedWidgetConfig {
    #[serde(rename = "schema_version")]
    pub schema_version: WidgetConfigSchemaVersion,
    #[serde(rename = "payload")]
    pub payload: String,
}

impl VersionedWidgetConfig {
    pub fn encode<C: WidgetConfig>(config: &C) -> Result<Self, serde_json::Error> {
        Ok(Self {
            schema_version: C::SCHEMA_VERSION,
            payload: serde_json::to_string(config)?,
        })
    }

    pub fn decode<C: WidgetConfig>(&self) -> Option<C> {
        if self.schema_version != C::SCHEMA_VERSION {
            return None;
        }
        serde_json::from_str(&self.payload).ok()
    }
}

pub fn decode_or_default<C: WidgetConfig>(raw: Option<VersionedWidgetConfig>) -> C {
    raw.and_then(|v| v.decode::<C>()).unwrap_or_default()
}

macro_rules! define_string_id {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(SmolStr);

        impl $name {
            pub fn generate() -> Self {
                Self(format_smolstr!("{}", Uuid::new_v4()))
            }

            pub const fn new_static(value: &'static str) -> Self {
                Self(SmolStr::new_static(value))
            }

            pub fn new(value: impl Into<SmolStr>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                self.0.as_str()
            }
        }

        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                self.0.as_str()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.0.as_str())
            }
        }
    };
}

define_string_id!(WorkspaceId);
define_string_id!(PaneId);
define_string_id!(TabId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FollowGroup(u8);

impl FollowGroup {
    pub const GROUP_1: Self = Self(1);
    pub const GROUP_2: Self = Self(2);
    pub const GROUP_3: Self = Self(3);
    pub const GROUP_4: Self = Self(4);
    pub const GROUP_5: Self = Self(5);
    pub const GROUP_6: Self = Self(6);
    pub const GROUP_7: Self = Self(7);
    pub const GROUP_8: Self = Self(8);
    pub const GROUP_9: Self = Self(9);

    pub const ALL: [Self; 9] = [
        Self::GROUP_1,
        Self::GROUP_2,
        Self::GROUP_3,
        Self::GROUP_4,
        Self::GROUP_5,
        Self::GROUP_6,
        Self::GROUP_7,
        Self::GROUP_8,
        Self::GROUP_9,
    ];

    pub const fn new(number: u8) -> Option<Self> {
        if number >= 1 && number <= 9 {
            Some(Self(number))
        } else {
            None
        }
    }

    pub const fn number(self) -> u8 {
        self.0
    }

    pub const fn index(self) -> usize {
        (self.0 - 1) as usize
    }
}

impl Serialize for FollowGroup {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.0)
    }
}

impl<'de> Deserialize<'de> for FollowGroup {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let number = u8::deserialize(deserializer)?;
        Self::new(number).ok_or_else(|| D::Error::custom("follow group must be in 1..=9"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SplitOrientation {
    #[serde(rename = "horizontal")]
    Horizontal,
    #[serde(rename = "vertical")]
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SplitRatio(u16);

impl SplitRatio {
    pub const MIN_BPS: u16 = 500;
    pub const MAX_BPS: u16 = 9500;
    pub const HALF: Self = Self(5000);

    pub fn new(value: f32) -> Option<Self> {
        if !value.is_finite() || !(0.05..=0.95).contains(&value) {
            return None;
        }
        let bps = (value * 10_000.0).round() as u16;
        Some(Self(bps.clamp(Self::MIN_BPS, Self::MAX_BPS)))
    }

    pub fn clamped(value: f32) -> Self {
        let clamped = if value.is_finite() {
            value.clamp(0.05, 0.95)
        } else {
            0.5
        };
        let bps = (clamped * 10_000.0).round() as u16;
        Self(bps.clamp(Self::MIN_BPS, Self::MAX_BPS))
    }

    pub const fn get(self) -> f32 {
        self.0 as f32 / 10_000.0
    }
}

impl Default for SplitRatio {
    fn default() -> Self {
        Self::HALF
    }
}

impl Serialize for SplitRatio {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f32(self.get())
    }
}

impl<'de> Deserialize<'de> for SplitRatio {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = f32::deserialize(deserializer)?;
        Ok(Self::clamped(value))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentTabSpec {
    #[serde(rename = "id")]
    pub id: TabId,
    #[serde(rename = "selection", default)]
    pub selection: Option<InstrumentSelection>,
    #[serde(rename = "pinned", default)]
    pub pinned: bool,
    #[serde(rename = "config", default)]
    pub config: Option<VersionedWidgetConfig>,
}

impl InstrumentTabSpec {
    pub fn empty() -> Self {
        Self {
            id: TabId::generate(),
            selection: None,
            pinned: true,
            config: None,
        }
    }

    pub fn with_selection(selection: InstrumentSelection, pinned: bool) -> Self {
        Self {
            id: TabId::generate(),
            selection: Some(selection),
            pinned,
            config: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum PaneContentSpec {
    #[serde(rename = "empty")]
    Empty,
    #[serde(rename = "widget")]
    Widget {
        #[serde(rename = "widget_id")]
        widget_id: SmolStr,
        #[serde(rename = "config", default)]
        config: Option<VersionedWidgetConfig>,
    },
    #[serde(rename = "tabbed_widget")]
    TabbedWidget {
        #[serde(rename = "widget_id")]
        widget_id: SmolStr,
        #[serde(rename = "tabs")]
        tabs: Vec<InstrumentTabSpec>,
        #[serde(rename = "active_tab", default)]
        active_tab: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneSpec {
    #[serde(rename = "id")]
    pub id: PaneId,
    #[serde(rename = "content")]
    pub content: PaneContentSpec,
    #[serde(rename = "follow_group", default)]
    pub follow_group: Option<FollowGroup>,
}

impl PaneSpec {
    pub fn empty() -> Self {
        Self {
            id: PaneId::generate(),
            content: PaneContentSpec::Empty,
            follow_group: None,
        }
    }

    pub fn widget(widget_id: impl Into<SmolStr>, config: Option<VersionedWidgetConfig>) -> Self {
        Self {
            id: PaneId::generate(),
            content: PaneContentSpec::Widget {
                widget_id: widget_id.into(),
                config,
            },
            follow_group: None,
        }
    }

    pub fn tabbed_widget(
        widget_id: impl Into<SmolStr>,
        tabs: Vec<InstrumentTabSpec>,
        active_tab: usize,
    ) -> Self {
        Self {
            id: PaneId::generate(),
            content: PaneContentSpec::TabbedWidget {
                widget_id: widget_id.into(),
                tabs,
                active_tab,
            },
            follow_group: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum WorkspaceLayout {
    #[serde(rename = "pane")]
    Pane {
        #[serde(rename = "pane")]
        pane: PaneSpec,
    },
    #[serde(rename = "split")]
    Split {
        #[serde(rename = "orientation")]
        orientation: SplitOrientation,
        #[serde(rename = "ratio")]
        ratio: SplitRatio,
        #[serde(rename = "head")]
        head: Box<Self>,
        #[serde(rename = "tail")]
        tail: Box<Self>,
    },
}

impl WorkspaceLayout {
    pub fn single_empty_pane() -> Self {
        Self::Pane {
            pane: PaneSpec::empty(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEntry {
    #[serde(rename = "id")]
    pub id: WorkspaceId,
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(rename = "layout")]
    pub layout: WorkspaceLayout,
}

impl WorkspaceEntry {
    pub fn new_empty(name: impl Into<SmolStr>) -> Self {
        Self {
            id: WorkspaceId::generate(),
            name: name.into(),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec::empty(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspacesDocument {
    #[serde(rename = "schema_version")]
    pub schema_version: u32,
    #[serde(rename = "active", default)]
    pub active: Option<WorkspaceId>,
    #[serde(rename = "entries")]
    pub entries: Vec<WorkspaceEntry>,
    #[serde(rename = "widget_defaults", default)]
    pub widget_defaults: BTreeMap<SmolStr, VersionedWidgetConfig>,
}

impl WorkspacesDocument {
    pub fn single_default(name: impl Into<SmolStr>) -> Self {
        let entry = WorkspaceEntry::new_empty(name);
        let active = Some(entry.id.clone());
        Self {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            active,
            entries: vec![entry],
            widget_defaults: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum WorkspaceNameError {
    #[error("workspace name must not be empty")]
    Empty,
    #[error("workspace name exceeds maximum length")]
    TooLong,
    #[error("workspace name is already taken")]
    Taken,
}

pub fn validate_workspace_name(raw: &str) -> Result<SmolStr, WorkspaceNameError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(WorkspaceNameError::Empty);
    }
    if trimmed.chars().count() > MAX_WORKSPACE_NAME_CHARS {
        return Err(WorkspaceNameError::TooLong);
    }
    Ok(SmolStr::new(trimmed))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRecovery {
    pub backup_path: PathBuf,
    pub reason: SmolStr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceLoadResult {
    pub document: WorkspacesDocument,
    pub recovery: Option<WorkspaceRecovery>,
}

#[derive(Debug, Error)]
pub enum WorkspaceStoreError {
    #[error("workspace storage io failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("workspace serialization failed: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("workspace store worker stopped")]
    WorkerStopped,
}

pub fn save_atomic(path: &Path, document: &WorkspacesDocument) -> Result<(), WorkspaceStoreError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let bytes = serde_json::to_vec_pretty(document)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

pub fn load_or_recover(
    path: &Path,
    default_name: &str,
) -> Result<WorkspaceLoadResult, WorkspaceStoreError> {
    let raw = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(WorkspaceLoadResult {
                document: WorkspacesDocument::single_default(default_name),
                recovery: None,
            });
        }
        Err(err) => return Err(WorkspaceStoreError::Io(err)),
    };

    match serde_json::from_slice::<WorkspacesDocument>(&raw) {
        Ok(doc) if doc.schema_version == WORKSPACES_SCHEMA_VERSION && !doc.entries.is_empty() => {
            Ok(WorkspaceLoadResult {
                document: doc,
                recovery: None,
            })
        }
        Ok(_) => {
            let backup_path = quarantine_corrupt_file(path)?;
            Ok(WorkspaceLoadResult {
                document: WorkspacesDocument::single_default(default_name),
                recovery: Some(WorkspaceRecovery {
                    backup_path,
                    reason: SmolStr::new_static("unsupported schema or empty entries"),
                }),
            })
        }
        Err(err) => {
            let backup_path = quarantine_corrupt_file(path)?;
            Ok(WorkspaceLoadResult {
                document: WorkspacesDocument::single_default(default_name),
                recovery: Some(WorkspaceRecovery {
                    backup_path,
                    reason: SmolStr::new(err.to_string()),
                }),
            })
        }
    }
}

fn quarantine_corrupt_file(path: &Path) -> Result<PathBuf, std::io::Error> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspaces.json");
    let backup = path.with_file_name(format!("{file_name}.corrupt.{ts}"));
    fs::rename(path, &backup)?;
    Ok(backup)
}

struct PendingSaveState {
    latest: WorkspacesDocument,
    pending: Option<WorkspacesDocument>,
    flush_waiters: Vec<oneshot::Sender<Result<(), WorkspaceStoreError>>>,
    closed: bool,
}

pub struct WorkspaceStore {
    state: Arc<Mutex<PendingSaveState>>,
    notify: Arc<Notify>,
    worker: Option<JoinHandle<()>>,
}

impl WorkspaceStore {
    pub fn open_at(
        path: PathBuf,
        runtime: &Handle,
        default_name: &str,
        debounce: Duration,
    ) -> Result<(Self, Option<WorkspaceRecovery>), WorkspaceStoreError> {
        let loaded = load_or_recover(&path, default_name)?;
        let state = Arc::new(Mutex::new(PendingSaveState {
            latest: loaded.document,
            pending: None,
            flush_waiters: Vec::new(),
            closed: false,
        }));
        let notify = Arc::new(Notify::new());
        let worker_state = Arc::clone(&state);
        let worker_notify = Arc::clone(&notify);
        let worker = runtime.spawn(async move {
            run_debounced_saver(path, debounce, worker_state, worker_notify).await;
        });
        Ok((
            Self {
                state,
                notify,
                worker: Some(worker),
            },
            loaded.recovery,
        ))
    }

    pub fn current(&self) -> WorkspacesDocument {
        self.state.lock().latest.clone()
    }

    pub fn schedule_save(&self, document: WorkspacesDocument) -> Result<(), WorkspaceStoreError> {
        let mut guard = self.state.lock();
        if guard.closed {
            return Err(WorkspaceStoreError::WorkerStopped);
        }
        guard.latest = document.clone();
        guard.pending = Some(document);
        drop(guard);
        self.notify.notify_one();
        Ok(())
    }

    pub async fn flush(&self) -> Result<(), WorkspaceStoreError> {
        let rx = {
            let mut guard = self.state.lock();
            if guard.closed {
                return Err(WorkspaceStoreError::WorkerStopped);
            }
            let (tx, rx) = oneshot::channel();
            guard.flush_waiters.push(tx);
            rx
        };
        self.notify.notify_one();
        rx.await.map_err(|_| WorkspaceStoreError::WorkerStopped)?
    }
}

impl Drop for WorkspaceStore {
    fn drop(&mut self) {
        {
            let mut guard = self.state.lock();
            guard.closed = true;
            if let Some(doc) = guard.pending.take() {
                drop(doc);
            }
        }
        self.notify.notify_one();
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
    }
}

async fn run_debounced_saver(
    path: PathBuf,
    debounce: Duration,
    state: Arc<Mutex<PendingSaveState>>,
    notify: Arc<Notify>,
) {
    loop {
        let (has_pending, has_flush, closed) = {
            let guard = state.lock();
            (
                guard.pending.is_some(),
                !guard.flush_waiters.is_empty(),
                guard.closed,
            )
        };
        if closed {
            break;
        }
        if !has_pending && !has_flush {
            notify.notified().await;
            continue;
        }
        if !has_flush && !debounce.is_zero() {
            tokio::select! {
                () = tokio::time::sleep(debounce) => {}
                () = notify.notified() => {}
            }
            let should_continue_wait = {
                let guard = state.lock();
                guard.flush_waiters.is_empty() && !guard.closed && guard.pending.is_some()
            };
            if should_continue_wait {
                tokio::time::sleep(debounce).await;
            }
        }
        let (doc, waiters) = {
            let mut guard = state.lock();
            let doc = guard.pending.take();
            let waiters = std::mem::take(&mut guard.flush_waiters);
            (doc, waiters)
        };
        let result = match doc {
            Some(doc) => save_atomic(&path, &doc),
            None => Ok(()),
        };
        match result {
            Ok(()) => {
                for tx in waiters {
                    let _ = tx.send(Ok(()));
                }
            }
            Err(err) => {
                let msg = err.to_string();
                log::error!("failed to save workspace document: {msg}");
                for tx in waiters {
                    let _ = tx.send(Err(WorkspaceStoreError::Io(std::io::Error::other(
                        msg.clone(),
                    ))));
                }
            }
        }
    }
}
