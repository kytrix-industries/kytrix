use smol_str::SmolStr;

use crate::error::ProcessError;

pub trait ProcessLauncher: Send + Sync {
    fn spawn_detached(&self, program: &str, args: &[&str]) -> Result<(), ProcessError>;
    fn open_external_url(&self, url: &str) -> Result<(), ProcessError>;
}

pub fn is_allowed_external_url(url: &str) -> bool {
    let trimmed = url.trim();
    !trimmed.is_empty()
        && !trimmed.chars().any(char::is_control)
        && (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
}

pub fn open_external_url_cmd_for_os(url: &str) -> (&'static str, Vec<&str>) {
    #[cfg(target_os = "windows")]
    {
        ("rundll32.exe", vec!["url.dll,FileProtocolHandler", url])
    }
    #[cfg(target_os = "macos")]
    {
        ("open", vec![url])
    }
    #[cfg(target_os = "linux")]
    {
        ("xdg-open", vec![url])
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        ("xdg-open", vec![url])
    }
}

pub(crate) fn spawn_detached_command(program: &str, args: &[&str]) -> Result<(), ProcessError> {
    std::process::Command::new(program)
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|err| ProcessError::Execution(SmolStr::new(err.to_string())))
}

pub(crate) fn open_external_url_with(
    launcher: &dyn ProcessLauncher,
    url: &str,
) -> Result<(), ProcessError> {
    let trimmed = url.trim();
    if !is_allowed_external_url(trimmed) {
        return Err(ProcessError::InvalidUrl);
    }
    let (program, args) = open_external_url_cmd_for_os(trimmed);
    launcher.spawn_detached(program, &args)
}
