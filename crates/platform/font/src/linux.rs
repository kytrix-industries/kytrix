use std::path::PathBuf;

use crate::api::{
    CoreFontSpec, GlyphRasterRequest, GlyphRasterizer, RasterizedGlyphMetrics, SystemFontLocator,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct LinuxFontLocator;

impl SystemFontLocator for LinuxFontLocator {
    fn core_spec(&self) -> CoreFontSpec {
        CoreFontSpec {
            families: &[],
            generic_bindings: &[],
        }
    }

    fn resolve_font_paths(&self, _families: &[&str]) -> Vec<PathBuf> {
        Vec::new()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LinuxGlyphRasterizer;

impl GlyphRasterizer for LinuxGlyphRasterizer {
    fn rasterize(
        &mut self,
        _req: &GlyphRasterRequest<'_>,
        _out_alpha: &mut Vec<u8>,
    ) -> Option<RasterizedGlyphMetrics> {
        None
    }
}
