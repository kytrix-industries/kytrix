#[cfg(target_os = "linux")]
pub type NativeProxySource = crate::linux::LinuxProxySource;
#[cfg(target_os = "macos")]
pub type NativeProxySource = crate::macos::MacosProxySource;
#[cfg(target_os = "windows")]
pub type NativeProxySource = crate::windows::WindowsProxySource;
