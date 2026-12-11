use parking_lot::Mutex;

use crate::{
    error::EngineError,
    runtime::types::{WindowConfig, WindowDelegate},
};

static URL_OPENER: Mutex<fn(&str, &[&str])> = Mutex::new(spawn_detached);

pub(crate) fn spawn_detached(program: &str, args: &[&str]) {
    let _ = std::process::Command::new(program).args(args).spawn();
}

#[cfg(test)]
pub(crate) fn replace_url_opener(opener: fn(&str, &[&str])) -> fn(&str, &[&str]) {
    std::mem::replace(&mut *URL_OPENER.lock(), opener)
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
    let (program, args) = open_external_url_cmd(url);
    let opener = *URL_OPENER.lock();
    opener(program, &args);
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
