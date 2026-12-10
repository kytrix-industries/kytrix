pub mod cpu_ref;
pub mod wgpu_backend;

use std::path::Path;

pub use cpu_ref::CpuReferenceRenderer;
pub use wgpu_backend::{WgpuBackendMode, WgpuRenderer, WgpuSurface, WgpuSurfaceBackend};

use crate::{animation::MotionTable, error::RenderError, scene::DisplayList, text::GlyphAtlas};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    pub draw_calls: usize,
    pub solid_quads: usize,
    pub effect_quads: usize,
    pub glyph_quads: usize,
    pub chart_triangles: usize,
    pub atlas_upload_bytes: u64,
    pub frame_time_us: u64,
    pub backend_name: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageDiffMetrics {
    pub max_channel_diff: u8,
    pub mean_abs_diff: f32,
    pub differing_pixels: usize,
    pub total_pixels: usize,
}

impl ImageDiffMetrics {
    pub fn differing_ratio(&self) -> f32 {
        if self.total_pixels == 0 {
            return 0.0;
        }
        self.differing_pixels as f32 / self.total_pixels as f32
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    pub fn pixel_at(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0, 0, 0, 0];
        }
        let off = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.pixels[off],
            self.pixels[off + 1],
            self.pixels[off + 2],
            self.pixels[off + 3],
        ]
    }

    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<(), RenderError> {
        let img = image::RgbaImage::from_raw(self.width, self.height, self.pixels.clone())
            .ok_or_else(|| RenderError::Readback("invalid image buffer size".into()))?;
        img.save(path)
            .map_err(|e| RenderError::Readback(e.to_string().into()))
    }

    pub fn diff(
        &self,
        other: &Self,
        channel_tolerance: u8,
    ) -> Result<ImageDiffMetrics, RenderError> {
        if self.width != other.width || self.height != other.height {
            return Err(RenderError::Readback(
                "image dimensions do not match".into(),
            ));
        }
        let total = (self.width as usize) * (self.height as usize);
        let mut max_diff = 0u8;
        let mut sum_diff = 0u64;
        let mut diff_pixels = 0usize;
        for (a, b) in self
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(other.pixels.as_chunks::<4>().0.iter())
        {
            let dr = a[0].abs_diff(b[0]);
            let dg = a[1].abs_diff(b[1]);
            let db = a[2].abs_diff(b[2]);
            let da = a[3].abs_diff(b[3]);
            let m = dr.max(dg).max(db).max(da);
            if m > max_diff {
                max_diff = m;
            }
            if m > channel_tolerance {
                diff_pixels += 1;
            }
            sum_diff += dr as u64 + dg as u64 + db as u64 + da as u64;
        }
        Ok(ImageDiffMetrics {
            max_channel_diff: max_diff,
            mean_abs_diff: if total > 0 {
                sum_diff as f32 / (total as f32 * 4.0)
            } else {
                0.0
            },
            differing_pixels: diff_pixels,
            total_pixels: total,
        })
    }
}

pub trait RendererBackend {
    fn backend_name(&self) -> &'static str;
    fn completed_fence(&self) -> u64;
    fn render_frame(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError>;
    fn readback(&mut self) -> Result<RgbaImage, RenderError>;
}
