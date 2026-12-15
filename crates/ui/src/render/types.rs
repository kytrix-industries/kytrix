use crate::{
    animation::MotionTable,
    error::RenderError,
    headless::{RenderStats, RgbaImage},
    scene::DisplayList,
    text::atlas::GlyphAtlas,
};

pub trait RendererBackend {
    fn backend_name(&self) -> &'static str;
    fn completed_fence(&self) -> u64;
    fn render_frame(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError>;
    fn render_motion_only(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.render_frame(dl, motion, atlas)
    }
    fn set_frame_damage(&mut self, _damage_px: Option<[u32; 4]>) {}
    fn set_in_modal_loop(&mut self, _in_modal: bool) {}
    fn resize_surface(&mut self, _width: u32, _height: u32) {}
    fn trim_idle_resources(&mut self) {}
    fn readback(&mut self) -> Result<RgbaImage, RenderError>;
}
