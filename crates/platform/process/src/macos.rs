use std::path::{Path, PathBuf};

use smol_str::SmolStr;

use crate::{
    api::{ProcessLauncher, open_external_url_with, spawn_detached_command},
    error::ProcessError,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct MacOsProcessLauncher;

impl ProcessLauncher for MacOsProcessLauncher {
    fn spawn_detached(&self, program: &str, args: &[&str]) -> Result<(), ProcessError> {
        spawn_detached_command(program, args)
    }

    fn open_external_url(&self, url: &str) -> Result<(), ProcessError> {
        open_external_url_with(self, url)
    }
}

pub fn current_app_bundle_parent() -> Result<PathBuf, ProcessError> {
    let exe = std::env::current_exe().map_err(|_| ProcessError::ExecutablePath)?;
    let bundle = exe
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or(ProcessError::ExecutablePath)?;
    bundle
        .parent()
        .map(Path::to_path_buf)
        .ok_or(ProcessError::ExecutablePath)
}

pub fn extract_app_bundle(archive_path: &Path) -> Result<(), ProcessError> {
    let parent = current_app_bundle_parent()?;
    let status = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(archive_path)
        .arg("-C")
        .arg(parent)
        .status()
        .map_err(|err| ProcessError::Execution(SmolStr::new(err.to_string())))?;
    if status.success() {
        Ok(())
    } else {
        Err(ProcessError::Execution(SmolStr::new_static(
            "tar extraction failed",
        )))
    }
}
