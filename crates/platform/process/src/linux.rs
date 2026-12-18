use std::{os::unix::fs::PermissionsExt, path::Path};

use smol_str::SmolStr;

use crate::{
    api::{ProcessLauncher, open_external_url_with, spawn_detached_command},
    error::ProcessError,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct LinuxProcessLauncher;

impl ProcessLauncher for LinuxProcessLauncher {
    fn spawn_detached(&self, program: &str, args: &[&str]) -> Result<(), ProcessError> {
        spawn_detached_command(program, args)
    }

    fn open_external_url(&self, url: &str) -> Result<(), ProcessError> {
        open_external_url_with(self, url)
    }
}

pub fn is_appimage_runtime() -> bool {
    std::env::var_os("APPIMAGE").is_some()
}

pub fn replace_appimage(installer_path: &Path) -> Result<(), ProcessError> {
    let target = std::env::var_os("APPIMAGE")
        .map(std::path::PathBuf::from)
        .ok_or(ProcessError::UnsupportedPlatform)?;
    let staged = target.with_extension("AppImage.new");
    std::fs::copy(installer_path, &staged)
        .map_err(|err| ProcessError::Execution(SmolStr::new(err.to_string())))?;
    let perms = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(&staged, perms)
        .map_err(|err| ProcessError::Execution(SmolStr::new(err.to_string())))?;
    std::fs::rename(&staged, &target)
        .map_err(|err| ProcessError::Execution(SmolStr::new(err.to_string())))?;
    Ok(())
}
