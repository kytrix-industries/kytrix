use std::path::Path;

use data_core::download::ReleaseFormat;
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
                cfg!(target_os = "linux") && std::env::var_os("APPIMAGE").is_some()
            }
        }
    }

    fn install(&self, installer_path: &Path, format: ReleaseFormat) -> Result<(), InstallError> {
        if !self.is_supported(format) {
            return Err(InstallError::UnsupportedPlatform);
        }
        #[cfg(windows)]
        {
            let exe = std::env::current_exe().map_err(|_| InstallError::ExecutablePath)?;
            let dir = exe.parent().ok_or(InstallError::ExecutablePath)?;
            let dir_arg = format!("/D={}", dir.display());
            std::process::Command::new(installer_path)
                .arg("/P")
                .arg("/UPDATE")
                .arg(dir_arg)
                .spawn()
                .map_err(|err| InstallError::Execution {
                    reason: SmolStr::new(err.to_string()),
                })?;
            Ok(())
        }
        #[cfg(target_os = "macos")]
        {
            let exe = std::env::current_exe().map_err(|_| InstallError::ExecutablePath)?;
            let bundle = exe
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .ok_or(InstallError::ExecutablePath)?;
            let parent = bundle.parent().ok_or(InstallError::ExecutablePath)?;
            let status = std::process::Command::new("tar")
                .arg("-xzf")
                .arg(installer_path)
                .arg("-C")
                .arg(parent)
                .status()
                .map_err(|err| InstallError::Execution {
                    reason: SmolStr::new(err.to_string()),
                })?;
            if status.success() {
                Ok(())
            } else {
                Err(InstallError::Execution {
                    reason: SmolStr::new_static("tar extraction failed"),
                })
            }
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::PermissionsExt;
            let target = std::env::var_os("APPIMAGE")
                .map(std::path::PathBuf::from)
                .ok_or(InstallError::UnsupportedPlatform)?;
            let staged = target.with_extension("AppImage.new");
            std::fs::copy(installer_path, &staged).map_err(|err| InstallError::Execution {
                reason: SmolStr::new(err.to_string()),
            })?;
            let perms = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&staged, perms).map_err(|err| InstallError::Execution {
                reason: SmolStr::new(err.to_string()),
            })?;
            std::fs::rename(&staged, &target).map_err(|err| InstallError::Execution {
                reason: SmolStr::new(err.to_string()),
            })?;
            Ok(())
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            let _ = installer_path;
            Err(InstallError::UnsupportedPlatform)
        }
    }
}
