#[cfg(target_os = "linux")]
pub type NativeProcessLauncher = crate::linux::LinuxProcessLauncher;
#[cfg(target_os = "macos")]
pub type NativeProcessLauncher = crate::macos::MacOsProcessLauncher;
#[cfg(target_os = "windows")]
pub type NativeProcessLauncher = crate::windows::WindowsProcessLauncher;
