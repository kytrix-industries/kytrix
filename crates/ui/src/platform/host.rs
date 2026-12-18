#[cfg(target_os = "macos")]
use std::sync::Arc;

use parking_lot::Mutex;
use platform_process::{
    api::{
        ProcessLauncher, is_allowed_external_url as process_is_allowed_external_url,
        open_external_url_cmd_for_os,
    },
    native::NativeProcessLauncher,
};

#[cfg(target_os = "macos")]
use crate::platform::native_host::MacOsHostBridge;
#[cfg(target_os = "linux")]
use crate::platform::native_host::WaylandHostBridge;
#[cfg(target_os = "windows")]
use crate::platform::native_host::Win32HostBridge;
use crate::{
    error::EngineError,
    platform::convert::{phys_dims_for, window_config_to_platform},
    render::{bridge::NativeRenderer, types::BackendMode},
    runtime::{
        desktop::DesktopApp,
        types::{WindowConfig, WindowDelegate},
    },
};

fn default_spawn_detached(program: &str, args: &[&str]) {
    let _ = NativeProcessLauncher {}.spawn_detached(program, args);
}

static SPAWN_DETACHED_FN: Mutex<fn(&str, &[&str])> = Mutex::new(default_spawn_detached);

pub(crate) fn replace_spawn_detached(f: fn(&str, &[&str])) -> fn(&str, &[&str]) {
    std::mem::replace(&mut *SPAWN_DETACHED_FN.lock(), f)
}

pub(crate) fn spawn_detached(program: &str, args: &[&str]) {
    let f = *SPAWN_DETACHED_FN.lock();
    f(program, args);
}

pub(crate) fn is_allowed_external_url(url: &str) -> bool {
    process_is_allowed_external_url(url)
}

pub(crate) fn open_external_url_cmd(url: &str) -> (&'static str, Vec<&str>) {
    open_external_url_cmd_for_os(url)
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
    let pcfg = window_config_to_platform(&config);
    #[cfg(target_os = "windows")]
    {
        let mut host = Win32HostBridge::connect(&pcfg, true)?;
        let surf = host.surface_handle();
        DesktopApp::run_with_deferred_renderer(
            &mut host,
            &mut |size, scale| {
                let (pw, ph) = phys_dims_for(size, scale);
                platform_desktop_render::windows::renderer::D3d12Renderer::new_for_win32_window(
                    surf.hwnd,
                    surf.flush_first_reveal,
                    pw,
                    ph,
                    BackendMode::Auto,
                )
                .map(NativeRenderer)
            },
            &config,
            delegate,
        )
    }
    #[cfg(target_os = "macos")]
    {
        let mut host = MacOsHostBridge::connect(&pcfg)?;
        let surf = host.surface_handle();
        DesktopApp::run_with_deferred_renderer(
            &mut host,
            &mut |size, scale| {
                let (pw, ph) = phys_dims_for(size, scale);
                platform_desktop_render::macos::renderer::MetalRenderer::new_for_layer(
                    surf.layer_ptr,
                    pw,
                    ph,
                    scale.value().max(1.0),
                    BackendMode::Auto,
                    Some(Arc::clone(&surf.display_link_attached)),
                    Some(Arc::clone(&surf.take_drawable)),
                )
                .map(NativeRenderer)
            },
            &config,
            delegate,
        )
    }
    #[cfg(target_os = "linux")]
    {
        let mut host = WaylandHostBridge::connect(&pcfg)?;
        let surf = host.surface_handle()?;
        DesktopApp::run_with_deferred_renderer(
            &mut host,
            &mut |size, scale| {
                let (pw, ph) = phys_dims_for(size, scale);
                platform_desktop_render::linux::renderer::WgpuRenderer::new_for_wayland_handles(
                    surf.display_ptr,
                    surf.surface_ptr,
                    pw,
                    ph,
                    BackendMode::Auto,
                    true,
                )
                .map(NativeRenderer)
            },
            &config,
            delegate,
        )
    }
}
