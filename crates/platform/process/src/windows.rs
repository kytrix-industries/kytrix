use std::path::{Path, PathBuf};

use smol_str::SmolStr;

use crate::{
    api::{ProcessLauncher, open_external_url_with, spawn_detached_command},
    error::ProcessError,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsProcessLauncher;

impl ProcessLauncher for WindowsProcessLauncher {
    fn spawn_detached(&self, program: &str, args: &[&str]) -> Result<(), ProcessError> {
        spawn_detached_command(program, args)
    }

    fn open_external_url(&self, url: &str) -> Result<(), ProcessError> {
        open_external_url_with(self, url)
    }
}

pub fn current_exe_dir() -> Result<PathBuf, ProcessError> {
    let exe = std::env::current_exe().map_err(|_| ProcessError::ExecutablePath)?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or(ProcessError::ExecutablePath)
}

pub fn install_nsis(installer_path: &Path) -> Result<(), ProcessError> {
    let dir = current_exe_dir()?;
    let dir_arg = format!("/D={}", dir.display());
    std::process::Command::new(installer_path)
        .arg("/P")
        .arg("/UPDATE")
        .arg(dir_arg)
        .spawn()
        .map_err(|err| ProcessError::Execution(SmolStr::new(err.to_string())))?;
    Ok(())
}
