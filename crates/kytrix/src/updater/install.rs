use std::path::Path;

use data_core::download::ReleaseFormat;
use platform_process::error::ProcessError;
use smol_str::SmolStr;
use thiserror::Error;

#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum InstallError {
    #[error("automatic installation is not supported on this platform")]
    UnsupportedPlatform,
    #[error("unable to locate current executable path")]
    ExecutablePath,
    #[error("installer launch failed: {reason}")]
    Execution { reason: SmolStr },
}

impl From<ProcessError> for InstallError {
    fn from(err: ProcessError) -> Self {
        match err {
            ProcessError::UnsupportedPlatform => Self::UnsupportedPlatform,
            ProcessError::ExecutablePath => Self::ExecutablePath,
            ProcessError::InvalidUrl => Self::Execution {
                reason: SmolStr::new_static("disallowed external url"),
            },
            ProcessError::Execution(reason) => Self::Execution { reason },
        }
    }
}

pub trait InstallerBackend: Send + Sync {
    fn is_supported(&self, format: ReleaseFormat) -> bool;
    fn install(&self, installer_path: &Path, format: ReleaseFormat) -> Result<(), InstallError>;
}

#[derive(Default)]
pub struct NativeInstallerBackend;

impl InstallerBackend for NativeInstallerBackend {
    fn is_supported(&self, format: ReleaseFormat) -> bool {
        match format {
            ReleaseFormat::Nsis => cfg!(windows),
            ReleaseFormat::App => cfg!(target_os = "macos"),
            ReleaseFormat::AppImage => {
                #[cfg(target_os = "linux")]
                {
                    platform_process::linux::is_appimage_runtime()
                }
                #[cfg(not(target_os = "linux"))]
                {
                    false
                }
            }
        }
    }

    fn install(&self, installer_path: &Path, format: ReleaseFormat) -> Result<(), InstallError> {
        if !self.is_supported(format) {
            return Err(InstallError::UnsupportedPlatform);
        }
        #[cfg(windows)]
        {
            platform_process::windows::install_nsis(installer_path).map_err(InstallError::from)
        }
        #[cfg(target_os = "macos")]
        {
            platform_process::macos::extract_app_bundle(installer_path).map_err(InstallError::from)
        }
        #[cfg(target_os = "linux")]
        {
            platform_process::linux::replace_appimage(installer_path).map_err(InstallError::from)
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            let _ = installer_path;
            Err(InstallError::UnsupportedPlatform)
        }
    }
}
