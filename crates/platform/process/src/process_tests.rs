use std::sync::Mutex;

use smol_str::SmolStr;

use crate::{
    api::{
        ProcessLauncher, is_allowed_external_url, open_external_url_cmd_for_os,
        open_external_url_with,
    },
    error::ProcessError,
    native::NativeProcessLauncher,
};

struct RecordingLauncher {
    calls: Mutex<Vec<(String, Vec<String>)>>,
}

impl RecordingLauncher {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
        }
    }

    fn take(&self) -> Vec<(String, Vec<String>)> {
        std::mem::take(&mut *self.calls.lock().expect("lock"))
    }
}

impl ProcessLauncher for RecordingLauncher {
    fn spawn_detached(&self, program: &str, args: &[&str]) -> Result<(), ProcessError> {
        self.calls.lock().expect("lock").push((
            program.to_owned(),
            args.iter().map(|s| (*s).to_owned()).collect(),
        ));
        Ok(())
    }

    fn open_external_url(&self, url: &str) -> Result<(), ProcessError> {
        open_external_url_with(self, url)
    }
}

#[test]
fn external_url_validation_matches_ui_contract() {
    assert!(!is_allowed_external_url(""));
    assert!(!is_allowed_external_url("   \t "));
    assert!(!is_allowed_external_url("https://example.invalid/a\nb"));
    assert!(!is_allowed_external_url("https://example.invalid/a\rb"));
    assert!(!is_allowed_external_url("https://example.invalid/a\0b"));
    assert!(!is_allowed_external_url("file:///etc/passwd"));
    assert!(!is_allowed_external_url("javascript:alert(1)"));
    assert!(!is_allowed_external_url("ftp://example.invalid/file"));
    assert!(is_allowed_external_url("http://example.invalid"));
    assert!(is_allowed_external_url("https://example.invalid"));
    assert!(is_allowed_external_url("  https://example.invalid/path  "));
}

#[test]
fn external_url_command_construction_and_launcher_dispatch() {
    let url = "https://example.invalid/docs";
    let (program, args) = open_external_url_cmd_for_os(url);
    #[cfg(target_os = "windows")]
    {
        assert_eq!(program, "rundll32.exe");
        assert_eq!(args, vec!["url.dll,FileProtocolHandler", url]);
    }
    #[cfg(target_os = "macos")]
    {
        assert_eq!(program, "open");
        assert_eq!(args, vec![url]);
    }
    #[cfg(target_os = "linux")]
    {
        assert_eq!(program, "xdg-open");
        assert_eq!(args, vec![url]);
    }

    let launcher = RecordingLauncher::new();
    assert_eq!(
        launcher.open_external_url("file:///etc/passwd"),
        Err(ProcessError::InvalidUrl)
    );
    assert_eq!(
        launcher.open_external_url("   "),
        Err(ProcessError::InvalidUrl)
    );
    assert!(launcher.take().is_empty());

    assert!(
        launcher
            .open_external_url("  https://example.invalid/docs  ")
            .is_ok()
    );
    let recorded = launcher.take();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, program);
    assert_eq!(
        recorded[0].1,
        args.into_iter().map(str::to_owned).collect::<Vec<_>>()
    );
}

#[test]
fn native_launcher_rejects_invalid_urls_and_formats_errors() {
    let native = NativeProcessLauncher::default();
    assert_eq!(native.open_external_url(""), Err(ProcessError::InvalidUrl));
    assert_eq!(
        native.open_external_url("ftp://example.invalid"),
        Err(ProcessError::InvalidUrl)
    );
    assert_eq!(
        native.open_external_url("https://example.invalid/a\nb"),
        Err(ProcessError::InvalidUrl)
    );
    assert!(matches!(
        native.spawn_detached("__kytrix_nonexistent_cmd__", &[]),
        Err(ProcessError::Execution(_))
    ));

    assert_eq!(
        ProcessError::UnsupportedPlatform.to_string(),
        "automatic installation is not supported on this platform"
    );
    assert_eq!(
        ProcessError::ExecutablePath.to_string(),
        "unable to locate current executable path"
    );
    assert_eq!(
        ProcessError::InvalidUrl.to_string(),
        "disallowed external url"
    );
    assert_eq!(
        ProcessError::Execution(SmolStr::new_static("boom")).to_string(),
        "process execution failed: boom"
    );
}

#[cfg(target_os = "windows")]
#[test]
fn windows_current_exe_dir_resolves_existing_directory() {
    let dir = crate::windows::current_exe_dir().expect("exe dir");
    assert!(dir.is_dir());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_current_app_bundle_parent_returns_path_or_executable_error() {
    let _ = crate::macos::current_app_bundle_parent();
}

#[cfg(target_os = "linux")]
#[test]
fn linux_is_appimage_runtime_matches_env() {
    assert_eq!(
        crate::linux::is_appimage_runtime(),
        std::env::var_os("APPIMAGE").is_some()
    );
}
