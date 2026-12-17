#[test]
fn capacity_damage_tracker_and_backend_defaults_hardening() {
    ui::headless::verify_capacity_hardening();
}

#[test]
fn damage_state_and_motion_bounds_hardening() {
    ui::headless::verify_damage_and_motion_hardening();
}

#[test]
fn desktop_app_close_refresh_rate_ewma_and_errors_hardening() {
    ui::headless::verify_desktop_hardening();
}

#[cfg(target_os = "windows")]
#[test]
fn win32_cursor_event_slot_com_and_wndproc_hardening() {
    ui::headless::verify_win32_hardening();
}

#[cfg(target_os = "windows")]
#[test]
fn d3d12_device_and_presenter_hardening() {
    ui::headless::verify_d3d12_device_and_presenter_hardening();
}

#[cfg(target_os = "windows")]
#[test]
fn d3d12_memory_and_pipeline_hardening() {
    ui::headless::verify_d3d12_memory_and_pipeline_hardening();
}

#[cfg(target_os = "windows")]
#[test]
fn d3d12_visual_and_damage_hardening() {
    ui::headless::verify_d3d12_visual_and_damage_hardening();
}

#[cfg(target_os = "windows")]
#[test]
fn d3d12_error_seams_hardening() {
    ui::headless::verify_d3d12_error_seams_hardening();
}

#[cfg(target_os = "macos")]
#[test]
fn metal_backend_and_seams_hardening() {
    ui::headless::verify_metal_backend_and_seams();
}

#[cfg(target_os = "macos")]
#[test]
fn macos_platform_and_fonts_seams_hardening() {
    ui::headless::verify_macos_platform_seams();
}
