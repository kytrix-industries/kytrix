pub mod a11y;
pub mod animation;
pub mod app;
pub mod chart;
pub mod color;
pub mod error;
pub mod event;
pub mod headless;
pub mod interaction;
pub mod layout;
pub mod math;
pub mod platform;
pub mod reactive;
pub mod render;
pub mod resources;
pub mod scene;
pub mod style;
pub mod text;
pub mod tree;

pub fn engine_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
