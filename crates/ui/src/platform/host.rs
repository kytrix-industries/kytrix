use crate::{
    error::EngineError,
    runtime::types::{WindowConfig, WindowDelegate},
};

pub(crate) fn spawn_detached(program: &str, args: &[&str]) {
    let _ = std::process::Command::new(program).args(args).spawn();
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
