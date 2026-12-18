#[cfg(target_os = "windows")]
pub type NativeKeyring = crate::windows::WindowsKeyring;

#[cfg(target_os = "macos")]
pub type NativeKeyring = crate::macos::MacOsKeyring;

#[cfg(target_os = "linux")]
pub type NativeKeyring = crate::linux::LinuxKeyring;
