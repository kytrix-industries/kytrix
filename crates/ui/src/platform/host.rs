use parking_lot::Mutex;

use crate::{
    error::EngineError,
    runtime::types::{WindowConfig, WindowDelegate},
};

static SPAWN_DETACHED_FN: Mutex<fn(&str, &[&str])> = Mutex::new(real_spawn_detached);

pub(crate) fn real_spawn_detached(program: &str, args: &[&str]) {
    let _ = std::process::Command::new(program).args(args).spawn();
}

pub(crate) fn replace_spawn_detached(f: fn(&str, &[&str])) -> fn(&str, &[&str]) {
    std::mem::replace(&mut *SPAWN_DETACHED_FN.lock(), f)
}

pub(crate) fn spawn_detached(program: &str, args: &[&str]) {
    let f = *SPAWN_DETACHED_FN.lock();
    f(program, args);
}

pub(crate) fn is_allowed_external_url(url: &str) -> bool {
    let trimmed = url.trim();
    !trimmed.is_empty()
        && !trimmed.chars().any(char::is_control)
        && (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
}

pub(crate) fn open_external_url_cmd(url: &str) -> (&'static str, Vec<&str>) {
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
}

pub(crate) fn open_external_url(url: &str) {
    let trimmed = url.trim();
    if !is_allowed_external_url(trimmed) {
        return;
    }
    let (program, args) = open_external_url_cmd(trimmed);
    spawn_detached(program, &args);
}

pub(crate) fn run_native_desktop<D: WindowDelegate>(
    config: WindowConfig,
    delegate: &mut D,
) -> Result<(), EngineError> {
    #[cfg(target_os = "windows")]
    {
        crate::platform::windows::window::run_desktop(config, delegate)
    }
    #[cfg(target_os = "macos")]
    {
        crate::platform::macos::window::run_desktop(config, delegate)
    }
    #[cfg(target_os = "linux")]
    {
        crate::platform::linux::window::run_desktop(config, delegate)
    }
}
