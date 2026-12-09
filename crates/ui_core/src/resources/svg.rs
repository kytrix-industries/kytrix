use std::sync::Arc;

use bytes::Bytes;
use resvg::{tiny_skia, usvg};

use crate::{error::ResourceError, resources::image::DecodedImage};

#[derive(Clone)]
pub struct ParsedSvg {
    tree: Arc<usvg::Tree>,
    natural_width: f32,
    natural_height: f32,
}

impl ParsedSvg {
    pub fn parse(bytes: &[u8]) -> Result<Self, ResourceError> {
        let options = usvg::Options::default();
        let tree = usvg::Tree::from_data(bytes, &options)
            .map_err(|e| ResourceError::Svg(e.to_string().into()))?;
        let size = tree.size();
        Ok(Self {
            tree: Arc::new(tree),
            natural_width: size.width().max(1.0),
            natural_height: size.height().max(1.0),
        })
    }

    pub fn natural_size(&self) -> (f32, f32) {
        (self.natural_width, self.natural_height)
    }

    pub fn rasterize(&self, width: u32, height: u32) -> Result<DecodedImage, ResourceError> {
        let w = width.clamp(1, 4096);
        let h = height.clamp(1, 4096);
        let mut pixmap = tiny_skia::Pixmap::new(w, h)
            .ok_or_else(|| ResourceError::Svg("invalid pixmap dimensions".into()))?;
        let sx = w as f32 / self.natural_width;
        let sy = h as f32 / self.natural_height;
        let transform = tiny_skia::Transform::from_scale(sx, sy);
        resvg::render(&self.tree, transform, &mut pixmap.as_mut());
        let data = pixmap.take();
        Ok(DecodedImage::from_premul_rgba8(w, h, Bytes::from(data)))
    }
}
