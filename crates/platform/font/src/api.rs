use std::{path::PathBuf, sync::Arc};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum GenericFontRole {
    SansSerif,
    SystemUi,
    Monospace,
    Emoji,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CoreFontSpec {
    pub families: &'static [&'static str],
    pub generic_bindings: &'static [(GenericFontRole, &'static [&'static str])],
}

pub trait SystemFontLocator: Send + Sync {
    fn core_spec(&self) -> CoreFontSpec;
    fn resolve_font_paths(&self, families: &[&str]) -> Vec<PathBuf>;
}

pub type RetainFontBlobFn<'a> = &'a dyn Fn() -> Arc<dyn AsRef<[u8]> + Send + Sync>;

pub struct FontBlobRef<'a> {
    pub id: u64,
    pub face_index: u32,
    pub bytes: &'a [u8],
    pub retain: Option<RetainFontBlobFn<'a>>,
}

pub struct GlyphRasterRequest<'a> {
    pub font: FontBlobRef<'a>,
    pub glyph_id: u16,
    pub size_px: f32,
    pub subpx_x: u8,
    pub skew_deg: f32,
    pub embolden: bool,
    pub hint_grid: bool,
    pub axis_values: &'a [(u32, f32)],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RasterizedGlyphMetrics {
    pub width: u16,
    pub height: u16,
    pub bearing_x: i16,
    pub bearing_y: i16,
}

pub trait GlyphRasterizer {
    fn rasterize(
        &mut self,
        req: &GlyphRasterRequest<'_>,
        out_alpha: &mut Vec<u8>,
    ) -> Option<RasterizedGlyphMetrics>;
}
