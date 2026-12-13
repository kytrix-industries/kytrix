pub mod host;
pub(crate) mod scroll;
pub mod types;

#[cfg(target_os = "windows")]
pub mod windows;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(test)]
mod platform_tests;

#[cfg(all(test, target_os = "macos"))]
mod macos_tests;

#[cfg(all(test, target_os = "linux"))]
mod linux_tests;
