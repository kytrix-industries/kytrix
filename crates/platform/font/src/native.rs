#[cfg(target_os = "linux")]
pub type NativeFontLocator = crate::linux::LinuxFontLocator;
#[cfg(target_os = "macos")]
pub type NativeFontLocator = crate::macos::MacOsFontLocator;
#[cfg(target_os = "windows")]
pub type NativeFontLocator = crate::windows::WindowsFontLocator;

#[cfg(target_os = "linux")]
pub type NativeGlyphRasterizer = crate::linux::LinuxGlyphRasterizer;
#[cfg(target_os = "macos")]
pub type NativeGlyphRasterizer = crate::macos::MacOsGlyphRasterizer;
#[cfg(target_os = "windows")]
pub type NativeGlyphRasterizer = crate::windows::WindowsGlyphRasterizer;
