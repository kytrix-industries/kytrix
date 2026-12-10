pub mod blit;
pub mod sdf;

use std::time::Instant;

use crate::{
    animation::MotionTable,
    error::RenderError,
    render::{
        RenderStats, RendererBackend, RgbaImage,
        cpu_ref::{
            blit::{
                LinearSurface, composite_layer, raster_backdrop_blur, raster_chart,
                raster_effect_quad, raster_glyph_quad, raster_image, raster_solid_quad,
            },
            sdf::linear_to_srgb_u8,
        },
    },
    scene::{BatchPlan, DisplayList, RenderBatch},
    text::GlyphAtlas,
};

pub struct CpuReferenceRenderer {
    surface: LinearSurface,
    fence: u64,
}

impl CpuReferenceRenderer {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            surface: LinearSurface::new(width, height),
            fence: 0,
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.surface.resize_and_clear(width, height, [0.0; 4]);
    }
}

impl RendererBackend for CpuReferenceRenderer {
    fn backend_name(&self) -> &'static str {
        "CpuReference"
    }

    fn completed_fence(&self) -> u64 {
        self.fence
    }

    fn render_frame(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        let start = Instant::now();
        let uploads = atlas.drain_dirty_uploads();
        let upload_bytes: u64 = uploads.iter().map(|u| u.pixels.len() as u64).sum();
        let clear = dl.clear_color.to_premul_linear().0;
        self.surface
            .resize_and_clear(dl.viewport_px[0], dl.viewport_px[1], clear);

        let plan = BatchPlan::build(dl);
        let mut layer_stack: Vec<(LinearSurface, f32)> = Vec::new();
        let mut chart_tris = 0usize;

        for batch in &plan.batches {
            let target = layer_stack
                .last_mut()
                .map_or(&mut self.surface, |(surf, _)| surf);
            match *batch {
                RenderBatch::SolidQuads { start, count } => {
                    for q in &plan.solid_quads[start as usize..(start + count) as usize] {
                        raster_solid_quad(target, q, &dl.clips, motion);
                    }
                }
                RenderBatch::EffectQuads { start, count } => {
                    for q in &plan.effect_quads[start as usize..(start + count) as usize] {
                        raster_effect_quad(target, q, &dl.clips, motion);
                    }
                }
                RenderBatch::GlyphQuads { start, count, .. } => {
                    for g in &plan.glyph_quads[start as usize..(start + count) as usize] {
                        raster_glyph_quad(target, g, &dl.glyph_runs, &dl.clips, motion, atlas);
                    }
                }
                RenderBatch::Chart(idx) => {
                    let chart = &dl.charts[idx as usize];
                    chart_tris += chart.indices.len() / 3;
                    raster_chart(target, chart, &dl.clips, motion);
                }
                RenderBatch::Image(idx) => {
                    if let Some(img) = dl.images.get(idx as usize) {
                        raster_image(target, img, &dl.clips, motion);
                    }
                }
                RenderBatch::BackdropBlur(idx) => {
                    let bd = &dl.backdrop_blurs[idx as usize];
                    raster_backdrop_blur(target, bd, &dl.clips, motion);
                }
                RenderBatch::PushLayer {
                    opacity, motion_id, ..
                } => {
                    let live_opacity = if motion_id != 0 {
                        (opacity * motion.get(motion_id).opacity()).clamp(0.0, 1.0)
                    } else {
                        opacity
                    };
                    layer_stack.push((
                        LinearSurface::new(dl.viewport_px[0], dl.viewport_px[1]),
                        live_opacity,
                    ));
                }
                RenderBatch::PopLayer => {
                    if let Some((finished, opacity)) = layer_stack.pop() {
                        let parent = layer_stack
                            .last_mut()
                            .map_or(&mut self.surface, |(surf, _)| surf);
                        composite_layer(parent, &finished, opacity);
                    }
                }
            }
        }

        while let Some((finished, opacity)) = layer_stack.pop() {
            let parent = layer_stack
                .last_mut()
                .map_or(&mut self.surface, |(surf, _)| surf);
            composite_layer(parent, &finished, opacity);
        }

        self.fence += 1;
        Ok(RenderStats {
            draw_calls: plan.draw_call_count,
            solid_quads: plan.solid_quads.len(),
            effect_quads: plan.effect_quads.len(),
            glyph_quads: plan.glyph_quads.len(),
            chart_triangles: chart_tris,
            atlas_upload_bytes: upload_bytes,
            frame_time_us: start.elapsed().as_micros() as u64,
            backend_name: self.backend_name(),
        })
    }

    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        let mut out = vec![0u8; self.surface.pixels.len() * 4];
        for (i, px) in self.surface.pixels.iter().enumerate() {
            let off = i * 4;
            let a = px[3].clamp(0.0, 1.0);
            if a <= 0.0001 {
                out[off] = 0;
                out[off + 1] = 0;
                out[off + 2] = 0;
                out[off + 3] = 0;
            } else {
                out[off] = linear_to_srgb_u8((px[0] / a).clamp(0.0, 1.0));
                out[off + 1] = linear_to_srgb_u8((px[1] / a).clamp(0.0, 1.0));
                out[off + 2] = linear_to_srgb_u8((px[2] / a).clamp(0.0, 1.0));
                out[off + 3] = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
        Ok(RgbaImage {
            width: self.surface.width,
            height: self.surface.height,
            pixels: out,
        })
    }
}
