use crate::{
    animation::MotionTable,
    error::RenderError,
    headless::{RenderStats, RgbaImage},
    scene::DisplayList,
    text::atlas::GlyphAtlas,
};

pub type RenderDamage = platform_desktop_render::packet::RenderDamage;
pub type BackendMode = platform_desktop_render::capacity::BackendMode;

pub trait RendererBackend {
    fn backend_name(&self) -> &'static str;
    fn completed_fence(&self) -> u64;
    fn render_frame(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError>;
    fn render_first_frame(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.render_frame(dl, motion, atlas)
    }
    fn render_motion_only(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.render_frame(dl, motion, atlas)
    }
    fn set_frame_damage(&mut self, _damage: RenderDamage) {}
    fn set_in_modal_loop(&mut self, _in_modal: bool) {}
    fn will_reconfigure_on_resize(&self, _width: u32, _height: u32) -> bool {
        false
    }
    fn resize_surface(&mut self, _width: u32, _height: u32) -> Result<(), RenderError> {
        Ok(())
    }
    fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn last_gpu_time_us(&self) -> f64 {
        0.0
    }
    fn readback(&mut self) -> Result<RgbaImage, RenderError>;
}
