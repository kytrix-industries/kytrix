use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

use crate::{
    chart::GpuChartVertex,
    color::Color,
    math::DeviceRect,
    resources::{DecodedImage, ResourceId},
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuClipEntry {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub parent: i32,
    pub motion_id: u32,
    pub _pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SolidQuad {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub color: [f32; 4],
    pub clip_id: u32,
    pub motion_id: u32,
    pub flags: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct EffectQuad {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub fill_a: [f32; 4],
    pub fill_b: [f32; 4],
    pub border_color: [f32; 4],
    pub shadow_color: [f32; 4],
    pub inner_shadow_color: [f32; 4],
    pub inner_shadow_params: [f32; 4],
    pub rim_primary: [f32; 4],
    pub rim_secondary: [f32; 4],
    pub rim_sheen: [f32; 4],
    pub rim_params: [f32; 4],
    pub border_width: f32,
    pub shadow_blur: f32,
    pub shadow_spread: f32,
    pub gradient_angle: f32,
    pub shadow_offset: [f32; 2],
    pub gradient_kind: u32,
    pub clip_id: u32,
    pub motion_id: u32,
    pub flags: u32,
    pub _pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct BackdropBlurItem {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub blur_px: f32,
    pub clip_id: u32,
    pub motion_id: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GlyphQuad {
    pub x: f32,
    pub y: f32,
    pub atlas_xy: u32,
    pub atlas_wh: u32,
    pub run_id: u32,
    pub page_flags: u32,
}

impl GlyphQuad {
    pub const FLAG_COLOR: u32 = 1 << 16;
    pub const FLAG_SUBPIXEL: u32 = 1 << 17;

    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        x: f32,
        y: f32,
        atlas_x: u16,
        atlas_y: u16,
        atlas_w: u16,
        atlas_h: u16,
        run_id: u32,
        page: u16,
        is_color: bool,
        is_subpixel: bool,
    ) -> Self {
        let mut page_flags = page as u32;
        if is_color {
            page_flags |= Self::FLAG_COLOR;
        }
        if is_subpixel {
            page_flags |= Self::FLAG_SUBPIXEL;
        }
        Self {
            x,
            y,
            atlas_xy: (atlas_x as u32) | ((atlas_y as u32) << 16),
            atlas_wh: (atlas_w as u32) | ((atlas_h as u32) << 16),
            run_id,
            page_flags,
        }
    }

    pub const fn atlas_x(self) -> u16 {
        (self.atlas_xy & 0xFFFF) as u16
    }

    pub const fn atlas_y(self) -> u16 {
        (self.atlas_xy >> 16) as u16
    }

    pub const fn atlas_w(self) -> u16 {
        (self.atlas_wh & 0xFFFF) as u16
    }

    pub const fn atlas_h(self) -> u16 {
        (self.atlas_wh >> 16) as u16
    }

    pub const fn page(self) -> u16 {
        (self.page_flags & 0xFFFF) as u16
    }

    pub const fn is_color(self) -> bool {
        (self.page_flags & Self::FLAG_COLOR) != 0
    }

    pub const fn is_subpixel(self) -> bool {
        (self.page_flags & Self::FLAG_SUBPIXEL) != 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GlyphRunMeta {
    pub color: [f32; 4],
    pub clip_id: u32,
    pub motion_id: u32,
    pub atlas_size: f32,
    pub flags: u32,
}

#[derive(Clone, Debug)]
pub struct ChartDrawItem {
    pub bounds: DeviceRect,
    pub clip_id: u32,
    pub motion_id: u32,
    pub vertices: Vec<GpuChartVertex>,
    pub indices: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct ImageDrawItem {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub uv: [f32; 4],
    pub tint: [f32; 4],
    pub resource_id: ResourceId,
    pub image: Arc<DecodedImage>,
    pub clip_id: u32,
    pub motion_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DrawItem {
    SolidQuad(u32),
    EffectQuad(u32),
    GlyphRange {
        start: u32,
        count: u32,
        page: u16,
        is_color: bool,
        is_subpixel: bool,
    },
    Chart(u32),
    Image(u32),
    BackdropBlur(u32),
    PushLayer {
        bounds: [f32; 4],
        opacity: f32,
        clip_id: u32,
        motion_id: u32,
    },
    PopLayer,
}

#[derive(Clone, Debug, Default)]
pub struct DisplayList {
    pub viewport_px: [u32; 2],
    pub clear_color: Color,
    pub clips: Vec<GpuClipEntry>,
    pub solid_quads: Vec<SolidQuad>,
    pub effect_quads: Vec<EffectQuad>,
    pub glyph_quads: Vec<GlyphQuad>,
    pub glyph_runs: Vec<GlyphRunMeta>,
    pub charts: Vec<ChartDrawItem>,
    pub images: Vec<ImageDrawItem>,
    pub backdrop_blurs: Vec<BackdropBlurItem>,
    pub items: Vec<DrawItem>,
    clip_stack: Vec<u32>,
}

impl DisplayList {
    pub fn new() -> Self {
        let mut dl = Self {
            viewport_px: [1, 1],
            clear_color: Color::BLACK,
            clips: Vec::with_capacity(64),
            solid_quads: Vec::with_capacity(256),
            effect_quads: Vec::with_capacity(64),
            glyph_quads: Vec::with_capacity(1024),
            glyph_runs: Vec::with_capacity(128),
            charts: Vec::with_capacity(8),
            images: Vec::with_capacity(16),
            backdrop_blurs: Vec::with_capacity(16),
            items: Vec::with_capacity(512),
            clip_stack: Vec::with_capacity(32),
        };
        dl.reset([1, 1], Color::BLACK);
        dl
    }

    pub fn reset(&mut self, viewport_px: [u32; 2], clear_color: Color) {
        self.viewport_px = [viewport_px[0].max(1), viewport_px[1].max(1)];
        self.clear_color = clear_color;
        self.clips.clear();
        self.solid_quads.clear();
        self.effect_quads.clear();
        self.glyph_quads.clear();
        self.glyph_runs.clear();
        self.charts.clear();
        self.images.clear();
        self.backdrop_blurs.clear();
        self.items.clear();
        self.clip_stack.clear();
        self.clips.push(GpuClipEntry {
            rect: [
                0.0,
                0.0,
                self.viewport_px[0] as f32,
                self.viewport_px[1] as f32,
            ],
            radii: [0.0; 4],
            parent: -1,
            motion_id: 0,
            _pad: [0; 2],
        });
        self.clip_stack.push(0);
    }

    pub fn current_clip(&self) -> u32 {
        self.clip_stack.last().copied().unwrap_or(0)
    }

    pub fn push_clip(&mut self, rect: [f32; 4], radii: [f32; 4]) -> u32 {
        self.push_clip_with_motion(rect, radii, 0)
    }

    pub fn push_clip_with_motion(
        &mut self,
        rect: [f32; 4],
        radii: [f32; 4],
        motion_id: u32,
    ) -> u32 {
        let parent = self.current_clip() as i32;
        let id = self.clips.len() as u32;
        self.clips.push(GpuClipEntry {
            rect,
            radii,
            parent,
            motion_id,
            _pad: [0; 2],
        });
        self.clip_stack.push(id);
        id
    }

    pub fn pop_clip(&mut self) {
        if self.clip_stack.len() > 1 {
            self.clip_stack.pop();
        }
    }

    pub fn emit_solid_quad(&mut self, mut quad: SolidQuad) {
        quad.clip_id = self.current_clip();
        let idx = self.solid_quads.len() as u32;
        self.solid_quads.push(quad);
        self.items.push(DrawItem::SolidQuad(idx));
    }

    pub fn emit_effect_quad(&mut self, mut quad: EffectQuad) {
        quad.clip_id = self.current_clip();
        let idx = self.effect_quads.len() as u32;
        self.effect_quads.push(quad);
        self.items.push(DrawItem::EffectQuad(idx));
    }

    pub fn push_glyph_run_meta(&mut self, mut meta: GlyphRunMeta) -> u32 {
        meta.clip_id = self.current_clip();
        let id = self.glyph_runs.len() as u32;
        self.glyph_runs.push(meta);
        id
    }

    pub fn emit_glyph_quad(&mut self, quad: GlyphQuad) {
        let page = quad.page();
        let is_color = quad.is_color();
        let is_subpixel = quad.is_subpixel();
        let idx = self.glyph_quads.len() as u32;
        self.glyph_quads.push(quad);
        if let Some(DrawItem::GlyphRange {
            start,
            count,
            page: prev_page,
            is_color: prev_color,
            is_subpixel: prev_subpx,
        }) = self.items.last_mut()
            && *start + *count == idx
            && *prev_page == page
            && *prev_color == is_color
            && *prev_subpx == is_subpixel
        {
            *count += 1;
            return;
        }
        self.items.push(DrawItem::GlyphRange {
            start: idx,
            count: 1,
            page,
            is_color,
            is_subpixel,
        });
    }

    pub fn emit_chart(&mut self, mut chart: ChartDrawItem) {
        if chart.indices.is_empty() {
            return;
        }
        chart.clip_id = self.current_clip();
        let idx = self.charts.len() as u32;
        self.charts.push(chart);
        self.items.push(DrawItem::Chart(idx));
    }

    pub fn emit_image(&mut self, mut img: ImageDrawItem) {
        img.clip_id = self.current_clip();
        let idx = self.images.len() as u32;
        self.images.push(img);
        self.items.push(DrawItem::Image(idx));
    }

    pub fn emit_backdrop_blur(&mut self, item: BackdropBlurItem) {
        let idx = self.backdrop_blurs.len() as u32;
        self.backdrop_blurs.push(item);
        self.items.push(DrawItem::BackdropBlur(idx));
    }

    pub fn push_layer(&mut self, bounds: [f32; 4], opacity: f32, motion_id: u32) {
        let clip_id = self.current_clip();
        self.items.push(DrawItem::PushLayer {
            bounds,
            opacity: opacity.clamp(0.0, 1.0),
            clip_id,
            motion_id,
        });
    }

    pub fn pop_layer(&mut self) {
        self.items.push(DrawItem::PopLayer);
    }
}
