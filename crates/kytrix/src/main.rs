#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use kytrix::app::{desktop::run_desktop_app, services::build_production_services};

fn main() {
    ui::runtime::desktop::DesktopApp::prewarm_gpu();

    let env = env_logger::Env::default().default_filter_or("info");
    env_logger::Builder::from_env(env)
        .format_timestamp_millis()
        .init();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to start tokio runtime");

    let services = match build_production_services(runtime.handle().clone()) {
        Ok(s) => s,
        Err(err) => {
            log::error!("failed to initialize kytrix services: {err}");
            return;
        }
    };

    if let Err(err) = run_desktop_app(services) {
        log::error!("kytrix desktop runtime exited with error: {err}");
    }
}
