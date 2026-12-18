use platform_desktop_render::packet::{AtlasSource, FramePacket, GpuTelemetry};

use crate::{
    animation::MotionTable,
    error::RenderError,
    headless::{RenderStats, RgbaImage},
    render::types::{BackendMode, RenderDamage, RendererBackend},
    scene::DisplayList,
    text::atlas::GlyphAtlas,
};

pub(crate) trait PlatformRenderer: Sized {
    fn new_headless_native(w: u32, h: u32, mode: BackendMode) -> Result<Self, RenderError>;
    fn backend_name_native(&self) -> &'static str;
    fn completed_fence_native(&self) -> u64;
    fn render_frame_native(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
    ) -> Result<RenderStats, RenderError>;
    fn render_first_frame_native(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
    ) -> Result<RenderStats, RenderError>;
    fn render_motion_only_native(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
    ) -> Result<RenderStats, RenderError>;
    fn set_frame_damage_native(&mut self, damage: RenderDamage);
    fn set_in_modal_loop_native(&mut self, in_modal: bool);
    fn will_reconfigure_on_resize_native(&self, width: u32, height: u32) -> bool;
    fn resize_native(&mut self, width: u32, height: u32) -> Result<(), RenderError>;
    fn trim_idle_resources_native(&mut self) -> Result<(), RenderError>;
    fn last_gpu_time_us_native(&self) -> f64;
    fn readback_native(&mut self) -> Result<RgbaImage, RenderError>;
    fn batch_rebuilds_native(&self) -> u64;
    fn kawase_pass_count_native(&self) -> u64;
    fn gpu_telemetry_native(&self) -> GpuTelemetry;
}

macro_rules! impl_platform_renderer {
    ($ty:ty, resize_ok) => {
        impl PlatformRenderer for $ty {
            fn new_headless_native(w: u32, h: u32, mode: BackendMode) -> Result<Self, RenderError> {
                Self::new_headless(w, h, mode)
            }
            fn backend_name_native(&self) -> &'static str {
                self.backend_name()
            }
            fn completed_fence_native(&self) -> u64 {
                self.completed_fence()
            }
            fn render_frame_native(
                &mut self,
                packet: &FramePacket<'_>,
                atlas: &dyn AtlasSource,
            ) -> Result<RenderStats, RenderError> {
                self.render_frame(packet, atlas)
            }
            fn render_first_frame_native(
                &mut self,
                packet: &FramePacket<'_>,
                atlas: &dyn AtlasSource,
            ) -> Result<RenderStats, RenderError> {
                self.render_first_frame(packet, atlas)
            }
            fn render_motion_only_native(
                &mut self,
                packet: &FramePacket<'_>,
                atlas: &dyn AtlasSource,
            ) -> Result<RenderStats, RenderError> {
                self.render_motion_only(packet, atlas)
            }
            fn set_frame_damage_native(&mut self, damage: RenderDamage) {
                self.set_frame_damage(damage);
            }
            fn set_in_modal_loop_native(&mut self, in_modal: bool) {
                self.set_in_modal_loop(in_modal);
            }
            fn will_reconfigure_on_resize_native(&self, width: u32, height: u32) -> bool {
                self.will_reconfigure_on_resize(width, height)
            }
            fn resize_native(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
                self.resize(width, height)
            }
            fn trim_idle_resources_native(&mut self) -> Result<(), RenderError> {
                self.trim_idle_resources()
            }
            fn last_gpu_time_us_native(&self) -> f64 {
                self.last_gpu_time_us()
            }
            fn readback_native(&mut self) -> Result<RgbaImage, RenderError> {
                self.readback()
            }
            fn batch_rebuilds_native(&self) -> u64 {
                self.batch_rebuilds()
            }
            fn kawase_pass_count_native(&self) -> u64 {
                self.kawase_pass_count()
            }
            fn gpu_telemetry_native(&self) -> GpuTelemetry {
                self.gpu_telemetry()
            }
        }
    };
    ($ty:ty, resize_unit) => {
        impl PlatformRenderer for $ty {
            fn new_headless_native(w: u32, h: u32, mode: BackendMode) -> Result<Self, RenderError> {
                Self::new_headless(w, h, mode)
            }
            fn backend_name_native(&self) -> &'static str {
                self.backend_name()
            }
            fn completed_fence_native(&self) -> u64 {
                self.completed_fence()
            }
            fn render_frame_native(
                &mut self,
                packet: &FramePacket<'_>,
                atlas: &dyn AtlasSource,
            ) -> Result<RenderStats, RenderError> {
                self.render_frame(packet, atlas)
            }
            fn render_first_frame_native(
                &mut self,
                packet: &FramePacket<'_>,
                atlas: &dyn AtlasSource,
            ) -> Result<RenderStats, RenderError> {
                self.render_first_frame(packet, atlas)
            }
            fn render_motion_only_native(
                &mut self,
                packet: &FramePacket<'_>,
                atlas: &dyn AtlasSource,
            ) -> Result<RenderStats, RenderError> {
                self.render_motion_only(packet, atlas)
            }
            fn set_frame_damage_native(&mut self, damage: RenderDamage) {
                self.set_frame_damage(damage);
            }
            fn set_in_modal_loop_native(&mut self, in_modal: bool) {
                self.set_in_modal_loop(in_modal);
            }
            fn will_reconfigure_on_resize_native(&self, width: u32, height: u32) -> bool {
                self.will_reconfigure_on_resize(width, height)
            }
            fn resize_native(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
                self.resize(width, height);
                Ok(())
            }
            fn trim_idle_resources_native(&mut self) -> Result<(), RenderError> {
                self.trim_idle_resources()
            }
            fn last_gpu_time_us_native(&self) -> f64 {
                self.last_gpu_time_us()
            }
            fn readback_native(&mut self) -> Result<RgbaImage, RenderError> {
                self.readback()
            }
            fn batch_rebuilds_native(&self) -> u64 {
                self.batch_rebuilds()
            }
            fn kawase_pass_count_native(&self) -> u64 {
                self.kawase_pass_count()
            }
            fn gpu_telemetry_native(&self) -> GpuTelemetry {
                self.gpu_telemetry()
            }
        }
    };
}

#[cfg(target_os = "windows")]
impl_platform_renderer!(
    platform_desktop_render::windows::renderer::D3d12Renderer,
    resize_ok
);

#[cfg(target_os = "macos")]
impl_platform_renderer!(
    platform_desktop_render::macos::renderer::MetalRenderer,
    resize_ok
);

#[cfg(target_os = "linux")]
impl_platform_renderer!(
    platform_desktop_render::linux::renderer::WgpuRenderer,
    resize_unit
);

pub struct NativeRenderer<R>(pub R);

impl<R: PlatformRenderer> NativeRenderer<R> {
    pub fn new_headless(w: u32, h: u32, mode: BackendMode) -> Result<Self, RenderError> {
        R::new_headless_native(w, h, mode).map(Self)
    }

    pub fn batch_rebuilds(&self) -> u64 {
        self.0.batch_rebuilds_native()
    }

    pub fn kawase_pass_count(&self) -> u64 {
        self.0.kawase_pass_count_native()
    }

    pub fn gpu_telemetry(&self) -> GpuTelemetry {
        self.0.gpu_telemetry_native()
    }
}

impl<R: PlatformRenderer> RendererBackend for NativeRenderer<R> {
    fn backend_name(&self) -> &'static str {
        self.0.backend_name_native()
    }

    fn completed_fence(&self) -> u64 {
        self.0.completed_fence_native()
    }

    fn render_frame(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        let packet = dl.to_frame_packet(motion);
        self.0.render_frame_native(&packet, atlas)
    }

    fn render_first_frame(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        let packet = dl.to_frame_packet(motion);
        self.0.render_first_frame_native(&packet, atlas)
    }

    fn render_motion_only(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        let packet = dl.to_frame_packet(motion);
        self.0.render_motion_only_native(&packet, atlas)
    }

    fn set_frame_damage(&mut self, damage: RenderDamage) {
        self.0.set_frame_damage_native(damage);
    }

    fn set_in_modal_loop(&mut self, in_modal: bool) {
        self.0.set_in_modal_loop_native(in_modal);
    }

    fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        self.0.will_reconfigure_on_resize_native(width, height)
    }

    fn resize_surface(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        self.0.resize_native(width, height)
    }

    fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        self.0.trim_idle_resources_native()
    }

    fn last_gpu_time_us(&self) -> f64 {
        self.0.last_gpu_time_us_native()
    }

    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        self.0.readback_native()
    }
}
