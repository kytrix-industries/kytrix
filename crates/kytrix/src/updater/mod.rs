pub mod dialog;
pub mod install;

use std::{path::PathBuf, sync::Arc, time::Duration};

use data_core::{
    DownloadId, DownloadManager, DownloadRequest, DownloadStatus, ReleaseFetcher, ReleaseManifest,
};
use parking_lot::Mutex;
use semver::Version;
use smol_str::{SmolStr, format_smolstr};
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;

use crate::updater::install::InstallerBackend;

pub const ROUTE_UPDATER: &str = "updater";
const INITIAL_CHECK_DELAY: Duration = Duration::from_secs(5);
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(300),
    Duration::from_secs(900),
];
const MAX_UPDATE_BYTES: usize = 512 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum UpdaterPhase {
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseManifest),
    Downloading {
        manifest: ReleaseManifest,
        task_id: DownloadId,
        staged_path: PathBuf,
        percent: Option<u8>,
        speed_mb_s: f64,
        paused: bool,
        pausing: bool,
    },
    ReadyToInstall {
        manifest: ReleaseManifest,
        staged_path: PathBuf,
    },
    Installing(ReleaseManifest),
    Failed {
        manifest: Option<ReleaseManifest>,
        reason: SmolStr,
    },
}

impl UpdaterPhase {
    pub fn shows_titlebar_badge(&self) -> bool {
        matches!(self, Self::Available(_) | Self::Failed { .. })
    }

    pub fn version_label(&self) -> Option<SmolStr> {
        match self {
            Self::Available(m)
            | Self::Downloading { manifest: m, .. }
            | Self::ReadyToInstall { manifest: m, .. }
            | Self::Installing(m)
            | Self::Failed {
                manifest: Some(m), ..
            } => Some(format_smolstr!("v{}", m.version)),
            _ => None,
        }
    }
}

pub struct UpdaterController {
    runtime: Handle,
    current_version: Version,
    fetcher: Arc<dyn ReleaseFetcher>,
    downloads: Arc<dyn DownloadManager>,
    installer: Arc<dyn InstallerBackend>,
    phase_tx: watch::Sender<UpdaterPhase>,
    check_cancel: Mutex<Option<CancellationToken>>,
    shutdown: CancellationToken,
    quit_requested: Arc<std::sync::atomic::AtomicBool>,
}

impl UpdaterController {
    pub fn new(
        runtime: Handle,
        current_version: Version,
        fetcher: Arc<dyn ReleaseFetcher>,
        downloads: Arc<dyn DownloadManager>,
        installer: Arc<dyn InstallerBackend>,
    ) -> Arc<Self> {
        let (phase_tx, _) = watch::channel(UpdaterPhase::Idle);
        Arc::new(Self {
            runtime,
            current_version,
            fetcher,
            downloads,
            installer,
            phase_tx,
            check_cancel: Mutex::new(None),
            shutdown: CancellationToken::new(),
            quit_requested: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }

    pub fn current_version(&self) -> &Version {
        &self.current_version
    }

    pub fn phase(&self) -> UpdaterPhase {
        self.phase_tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<UpdaterPhase> {
        self.phase_tx.subscribe()
    }

    pub fn quit_requested(&self) -> bool {
        self.quit_requested
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn is_install_supported(&self, manifest: &ReleaseManifest) -> bool {
        manifest
            .asset_for(current_platform_key())
            .is_some_and(|asset| self.installer.is_supported(asset.format))
    }

    pub fn start_background_schedule(self: &Arc<Self>) {
        let this = Arc::clone(self);
        self.runtime.spawn(async move {
            tokio::select! {
                biased;
                _ = this.shutdown.cancelled() => return,
                _ = tokio::time::sleep(INITIAL_CHECK_DELAY) => {}
            }
            for attempt in 0..=RETRY_DELAYS.len() {
                if this.shutdown.is_cancelled() {
                    return;
                }
                let cancel = this.shutdown.child_token();
                match this
                    .fetcher
                    .fetch_latest(&this.current_version, &cancel)
                    .await
                {
                    Ok(Some(manifest)) => {
                        let _ = this
                            .phase_tx
                            .send_replace(UpdaterPhase::Available(manifest));
                        return;
                    }
                    Ok(None) => {
                        let _ = this.phase_tx.send_replace(UpdaterPhase::UpToDate);
                        return;
                    }
                    Err(_) => {
                        if let Some(delay) = RETRY_DELAYS.get(attempt) {
                            tokio::select! {
                                biased;
                                _ = this.shutdown.cancelled() => return,
                                _ = tokio::time::sleep(*delay) => {}
                            }
                        }
                    }
                }
            }
        });
    }

    pub fn check_now(self: &Arc<Self>) {
        if let Some(prev) = self.check_cancel.lock().take() {
            prev.cancel();
        }
        let cancel = self.shutdown.child_token();
        *self.check_cancel.lock() = Some(cancel.clone());
        let _ = self.phase_tx.send_replace(UpdaterPhase::Checking);

        let this = Arc::clone(self);
        self.runtime.spawn(async move {
            match this
                .fetcher
                .fetch_latest(&this.current_version, &cancel)
                .await
            {
                Ok(Some(manifest)) => {
                    let _ = this
                        .phase_tx
                        .send_replace(UpdaterPhase::Available(manifest));
                }
                Ok(None) => {
                    let _ = this.phase_tx.send_replace(UpdaterPhase::UpToDate);
                }
                Err(err) => {
                    if !cancel.is_cancelled() {
                        let _ = this.phase_tx.send_replace(UpdaterPhase::Failed {
                            manifest: None,
                            reason: SmolStr::new(err.to_string()),
                        });
                    }
                }
            }
        });
    }

    pub fn start_download(self: &Arc<Self>, manifest: ReleaseManifest) {
        let Some(asset) = manifest.asset_for(current_platform_key()).cloned() else {
            let _ = self.phase_tx.send_replace(UpdaterPhase::Failed {
                manifest: Some(manifest),
                reason: SmolStr::new_static("no release asset for this platform"),
            });
            return;
        };
        let task_id = DownloadId::new_v4();
        let staged_path = std::env::temp_dir().join(format!(
            "kytrix-update-{}.bin",
            task_id.as_uuid().as_simple()
        ));
        let req = DownloadRequest {
            id: task_id,
            url: asset.url,
            destination: staged_path.clone(),
            route_key: SmolStr::new_static(ROUTE_UPDATER),
            expected_size: None,
            expected_sha256: None,
            max_bytes: MAX_UPDATE_BYTES,
        };
        let _ = self.phase_tx.send_replace(UpdaterPhase::Downloading {
            manifest: manifest.clone(),
            task_id,
            staged_path: staged_path.clone(),
            percent: Some(0),
            speed_mb_s: 0.0,
            paused: false,
            pausing: false,
        });

        let this = Arc::clone(self);
        self.runtime.spawn(async move {
            if let Err(err) = this.downloads.enqueue(req).await {
                let _ = this.phase_tx.send_replace(UpdaterPhase::Failed {
                    manifest: Some(manifest),
                    reason: SmolStr::new(err.to_string()),
                });
                return;
            }
            let mut rx = this.downloads.subscribe();
            loop {
                let task = rx.borrow().iter().find(|t| t.id == task_id).cloned();
                if let Some(t) = task {
                    let percent = t
                        .total_bytes
                        .filter(|&tot| tot > 0)
                        .map(|tot| ((t.downloaded_bytes.saturating_mul(100)) / tot).min(100) as u8);
                    match t.status {
                        DownloadStatus::Downloading => {
                            let _ = this.phase_tx.send_replace(UpdaterPhase::Downloading {
                                manifest: manifest.clone(),
                                task_id,
                                staged_path: staged_path.clone(),
                                percent,
                                speed_mb_s: f64::from(t.mb_per_second),
                                paused: false,
                                pausing: false,
                            });
                        }
                        DownloadStatus::Pausing => {
                            let _ = this.phase_tx.send_replace(UpdaterPhase::Downloading {
                                manifest: manifest.clone(),
                                task_id,
                                staged_path: staged_path.clone(),
                                percent,
                                speed_mb_s: 0.0,
                                paused: false,
                                pausing: true,
                            });
                        }
                        DownloadStatus::Paused => {
                            let _ = this.phase_tx.send_replace(UpdaterPhase::Downloading {
                                manifest: manifest.clone(),
                                task_id,
                                staged_path: staged_path.clone(),
                                percent,
                                speed_mb_s: 0.0,
                                paused: true,
                                pausing: false,
                            });
                        }
                        DownloadStatus::Completed => {
                            let _ = this.phase_tx.send_replace(UpdaterPhase::ReadyToInstall {
                                manifest,
                                staged_path,
                            });
                            return;
                        }
                        DownloadStatus::Failed(err) => {
                            let _ = this.phase_tx.send_replace(UpdaterPhase::Failed {
                                manifest: Some(manifest),
                                reason: SmolStr::new(err.to_string()),
                            });
                            return;
                        }
                        DownloadStatus::Deleting => return,
                    }
                }
                tokio::select! {
                    biased;
                    _ = this.shutdown.cancelled() => return,
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                }
            }
        });
    }

    pub fn pause_download(self: &Arc<Self>) {
        if let UpdaterPhase::Downloading { task_id, .. } = self.phase() {
            let downloads = Arc::clone(&self.downloads);
            self.runtime.spawn(async move {
                let _ = downloads.pause(task_id).await;
            });
        }
    }

    pub fn resume_download(self: &Arc<Self>) {
        if let UpdaterPhase::Downloading { task_id, .. } = self.phase() {
            let downloads = Arc::clone(&self.downloads);
            self.runtime.spawn(async move {
                let _ = downloads.resume(task_id).await;
            });
        }
    }

    pub fn cancel_download_or_ready(self: &Arc<Self>) {
        match self.phase() {
            UpdaterPhase::Downloading {
                manifest, task_id, ..
            } => {
                let downloads = Arc::clone(&self.downloads);
                let _ = self
                    .phase_tx
                    .send_replace(UpdaterPhase::Available(manifest));
                self.runtime.spawn(async move {
                    let _ = downloads.delete(task_id).await;
                });
            }
            UpdaterPhase::ReadyToInstall {
                manifest,
                staged_path,
            } => {
                let _ = std::fs::remove_file(staged_path);
                let _ = self
                    .phase_tx
                    .send_replace(UpdaterPhase::Available(manifest));
            }
            UpdaterPhase::Failed {
                manifest: Some(manifest),
                ..
            } => {
                let _ = self
                    .phase_tx
                    .send_replace(UpdaterPhase::Available(manifest));
            }
            UpdaterPhase::Failed { manifest: None, .. } => {
                let _ = self.phase_tx.send_replace(UpdaterPhase::Idle);
            }
            _ => {}
        }
    }

    pub fn install_ready(self: &Arc<Self>) {
        let UpdaterPhase::ReadyToInstall {
            manifest,
            staged_path,
        } = self.phase()
        else {
            return;
        };
        let Some(asset) = manifest.asset_for(current_platform_key()).cloned() else {
            let _ = self.phase_tx.send_replace(UpdaterPhase::Failed {
                manifest: Some(manifest),
                reason: SmolStr::new_static("unsupported platform"),
            });
            return;
        };
        let _ = self
            .phase_tx
            .send_replace(UpdaterPhase::Installing(manifest.clone()));
        let this = Arc::clone(self);
        let installer = Arc::clone(&self.installer);
        let quit_flag = Arc::clone(&self.quit_requested);
        self.runtime.spawn_blocking(
            move || match installer.install(&staged_path, asset.format) {
                Ok(()) => {
                    quit_flag.store(true, std::sync::atomic::Ordering::Release);
                }
                Err(err) => {
                    let _ = this.phase_tx.send_replace(UpdaterPhase::Failed {
                        manifest: Some(manifest),
                        reason: SmolStr::new(err.to_string()),
                    });
                }
            },
        );
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }
}

pub fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-aarch64"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    {
        "unknown"
    }
}
