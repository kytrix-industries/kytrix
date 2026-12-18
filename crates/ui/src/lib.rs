#[macro_use]
mod macros;

mod a11y;
mod layout;
mod platform;
mod render;
mod scene;

pub mod animation;
pub mod app;
pub mod chart;
pub mod color;
pub mod controls;
pub mod error;
pub mod event;
pub mod finance;
pub mod headless;
pub mod interaction;
pub mod kit;
pub mod math;
pub mod perf;
pub mod reactive;
pub mod resources;
pub mod runtime;
pub mod style;
pub mod text;
pub mod theme;
pub mod tooltip;
pub mod tree;

#[cfg(test)]
mod core_tests;
#[cfg(test)]
mod perf_tests;
#[cfg(test)]
mod platform_tests;
#[cfg(test)]
mod render_tests;
#[cfg(test)]
mod window_tests;
