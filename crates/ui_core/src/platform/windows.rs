pub(crate) mod a11y;
pub(crate) mod capabilities;
pub(crate) mod chrome;
pub(crate) mod clipboard;
pub(crate) mod composition;
pub(crate) mod dark_mode;
pub(crate) mod display_config;
pub(crate) mod dpi;
pub(crate) mod dpi_awareness;
pub(crate) mod event_loop;
pub(crate) mod icon;
pub(crate) mod ime;
pub(crate) mod placement;
pub(crate) mod window;

pub(crate) use window::unsupported_window_control;

pub(crate) fn run(app: crate::app::App) -> Result<(), crate::error::EngineError> {
    let capabilities = capabilities::detect();
    capabilities.log();
    if let Some(error) = capabilities.startup_error() {
        return Err(error);
    }
    event_loop::run(app).map_err(|error| capabilities::enrich(error, &capabilities))
}
