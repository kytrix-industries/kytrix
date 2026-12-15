pub mod capacity;
#[cfg(target_os = "windows")]
pub mod d3d12;
#[cfg(not(target_os = "windows"))]
pub mod surface;
pub mod types;
#[cfg(not(target_os = "windows"))]
pub mod wgpu_backend;
#[cfg(not(target_os = "windows"))]
pub mod wgpu_pass;

#[cfg(all(test, target_os = "windows"))]
mod capacity_tests;
#[cfg(all(test, target_os = "windows"))]
mod d3d12_tests;
#[cfg(all(test, not(target_os = "windows")))]
mod surface_tests;
