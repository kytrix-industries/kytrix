use parley::FontData;
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source, StrikeWith, image::Content},
    zeno::{Format, Transform, Vector},
};

use crate::text::cache::FontKey;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RasterMode {
    #[default]
    Grayscale,
    SubpixelLcd,
    Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub font_key: FontKey,
    pub glyph_id: u16,
    pub size_q: u16,
    pub subpx_x: u8,
    pub slant_q: i8,
    pub mode: RasterMode,
}

impl GlyphKey {
    pub fn new(
        font_key: FontKey,
        glyph_id: u16,
        device_font_size: f32,
        subpx_x_phase: u8,
        skew_deg: f32,
        mode: RasterMode,
    ) -> Self {
        Self {
            font_key,
            glyph_id,
            size_q: (device_font_size.clamp(1.0, 1024.0) * 4.0).round() as u16,
            subpx_x: subpx_x_phase & 3,
            slant_q: (skew_deg.clamp(-30.0, 30.0) * 2.0).round() as i8,
            mode,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphPixelFormat {
    Alpha8,
    SubpixelRgba8,
    ColorPremulRgba8,
}

#[derive(Clone, Debug)]
pub struct RasterizedGlyph {
    pub width: u16,
    pub height: u16,
    pub bearing_x: i16,
    pub bearing_y: i16,
    pub format: GlyphPixelFormat,
    pub pixels: Vec<u8>,
}

pub struct GlyphRasterizer {
    scale_cx: ScaleContext,
    stem_darkening: bool,
}

impl Default for GlyphRasterizer {
    fn default() -> Self {
        Self::new()
    }
}

impl GlyphRasterizer {
    pub fn new() -> Self {
        Self {
            scale_cx: ScaleContext::new(),
            stem_darkening: true,
        }
    }

    pub fn set_stem_darkening(&mut self, enabled: bool) {
        self.stem_darkening = enabled;
    }

    pub fn rasterize(&mut self, font_data: &FontData, key: GlyphKey) -> Option<RasterizedGlyph> {
        let font_ref = FontRef::from_index(font_data.data.as_ref(), font_data.index as usize)?;
        let size = (key.size_q as f32) * 0.25;
        let mut scaler = self
            .scale_cx
            .builder(font_ref)
            .size(size)
            .hint(size <= 48.0)
            .build();

        let offset = Vector::new((key.subpx_x as f32) * 0.25, 0.0);
        let sources: &[Source] = match key.mode {
            RasterMode::Color => &[
                Source::ColorOutline(0),
                Source::ColorBitmap(StrikeWith::BestFit),
                Source::Outline,
            ],
            RasterMode::Grayscale | RasterMode::SubpixelLcd => &[
                Source::ColorOutline(0),
                Source::ColorBitmap(StrikeWith::BestFit),
                Source::Outline,
                Source::Bitmap(StrikeWith::BestFit),
            ],
        };

        let mut render = Render::new(sources);
        match key.mode {
            RasterMode::Grayscale => {
                render.format(Format::Alpha);
            }
            RasterMode::SubpixelLcd => {
                render.format(Format::Subpixel);
            }
            RasterMode::Color => {
                render.format(Format::Alpha);
            }
        }
        render.offset(offset);
        if key.slant_q != 0 {
            let deg = (key.slant_q as f32) * 0.5;
            let rad = deg.to_radians();
            render.transform(Some(Transform::skew(
                swash::zeno::Angle::from_radians(-rad),
                swash::zeno::Angle::ZERO,
            )));
        }

        let image = render.render(&mut scaler, key.glyph_id)?;
        let w = image.placement.width;
        let h = image.placement.height;
        if w == 0 || h == 0 || w > u16::MAX as u32 || h > u16::MAX as u32 {
            return None;
        }
        let bearing_x = image.placement.left.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let bearing_y = image.placement.top.clamp(i16::MIN as i32, i16::MAX as i32) as i16;

        match image.content {
            Content::Color => {
                let mut pixels = image.data;
                premultiply_rgba8(&mut pixels);
                Some(RasterizedGlyph {
                    width: w as u16,
                    height: h as u16,
                    bearing_x,
                    bearing_y,
                    format: GlyphPixelFormat::ColorPremulRgba8,
                    pixels,
                })
            }
            Content::SubpixelMask => {
                let mut pixels = image.data;
                if self.stem_darkening && size <= 28.0 {
                    for px in pixels.as_chunks_mut::<4>().0 {
                        px[0] = darken_coverage(px[0]);
                        px[1] = darken_coverage(px[1]);
                        px[2] = darken_coverage(px[2]);
                        px[3] = px[0].max(px[1]).max(px[2]);
                    }
                } else {
                    for px in pixels.as_chunks_mut::<4>().0 {
                        px[3] = px[0].max(px[1]).max(px[2]);
                    }
                }
                Some(RasterizedGlyph {
                    width: w as u16,
                    height: h as u16,
                    bearing_x,
                    bearing_y,
                    format: GlyphPixelFormat::SubpixelRgba8,
                    pixels,
                })
            }
            Content::Mask => {
                let mut pixels = image.data;
                if self.stem_darkening && size <= 28.0 {
                    for p in &mut pixels {
                        *p = darken_coverage(*p);
                    }
                }
                Some(RasterizedGlyph {
                    width: w as u16,
                    height: h as u16,
                    bearing_x,
                    bearing_y,
                    format: GlyphPixelFormat::Alpha8,
                    pixels,
                })
            }
        }
    }
}

fn premultiply_rgba8(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3] as u16;
        if a == 255 {
            continue;
        }
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            continue;
        }
        px[0] = ((px[0] as u16 * a + 127) / 255) as u8;
        px[1] = ((px[1] as u16 * a + 127) / 255) as u8;
        px[2] = ((px[2] as u16 * a + 127) / 255) as u8;
    }
}

fn darken_coverage(v: u8) -> u8 {
    if v == 0 || v == 255 {
        return v;
    }
    let f = v as f32 / 255.0;
    let boosted = f.powf(0.86);
    (boosted * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}
