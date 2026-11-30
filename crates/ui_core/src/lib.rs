#[macro_use]
mod perf_macros;

pub mod a11y;
pub mod app;
pub mod error;
pub mod event;
pub mod focus;
pub mod interaction;
pub mod layout;
pub mod math;
pub mod node;
pub mod paint;
pub mod popup;
pub mod resources;
pub mod style;
pub mod text;
pub mod text_edit;
pub mod window;

#[cfg(feature = "perf-probe")]
pub mod perf;

#[cfg(feature = "test-support")]
pub mod test_support;

#[cfg(feature = "hud")]
mod debug_hud;
mod platform;
mod render;
