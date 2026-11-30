use std::{ops::Range, sync::Arc};

use crate::{
    math::{
        DevicePixelRatio, LogicalPoint, LogicalPx, LogicalRect, LogicalSize, Transform,
        physical_px, px,
    },
    paint::{
        atlas::{AtlasKind, AtlasTile},
        canvas::{Canvas, CanvasText},
        color::Color,
        geometry::{FULL_INDEX_RANGE, GeometryId},
    },
};

#[derive(Clone, Debug, PartialEq)]
pub enum Primitive {
    Quad(Quad),
    GlyphRun(GlyphRun),
    Text(Arc<CanvasText>),
    Image(Image),
    Path(Path),
    Shadow(Shadow),
    Clip(ClipOp),
    Geometry(GeometryDraw),
    Canvas(CanvasDraw),
}

#[derive(Clone, Debug, PartialEq)]
pub struct CanvasDraw {
    pub canvas: Arc<Canvas>,
    pub offset: LogicalPoint,
}

impl CanvasDraw {
    #[must_use]
    pub fn new(canvas: Arc<Canvas>) -> Self {
        Self {
            canvas,
            offset: LogicalPoint::ZERO,
        }
    }
}

impl std::ops::Deref for CanvasDraw {
    type Target = Canvas;

    fn deref(&self) -> &Self::Target {
        &self.canvas
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Quad {
    pub bounds: LogicalRect,
    pub corner_radius: [LogicalPx; 4],
    pub paint: QuadPaint,
}

#[derive(Clone, Debug, PartialEq)]
pub enum QuadPaint {
    Solid { fill: Color, border: Option<Border> },
    Gradient(Gradient),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
    pub width: LogicalPx,
    pub color: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gradient {
    pub from: Color,
    pub to: Color,
    pub kind: GradientKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GradientKind {
    Horizontal,
    Vertical,
    Radial,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GlyphRun {
    pub color: Color,
    pub glyphs: Vec<PositionedGlyph>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PositionedGlyph {
    pub tile: AtlasTile,
    pub position: LogicalPoint,
    pub size: LogicalSize,
}

pub(crate) const GLYPH_UV_UNITS: u16 = 2048;
pub(crate) const GLYPH_FLAG_COLOR: u8 = 1;
pub(crate) const GLYPH_FLAG_BLANK: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GlyphQuad {
    pub x: f32,
    pub y: f32,
    pub page: u8,
    pub gw: u8,
    pub gh: u8,
    pub flags: u8,
    pub uv: [u16; 4],
}

impl GlyphQuad {
    pub(crate) const BLANK: Self = Self {
        x: 0.0,
        y: 0.0,
        page: 0,
        gw: 0,
        gh: 0,
        flags: GLYPH_FLAG_BLANK,
        uv: [0; 4],
    };

    pub(crate) fn blank(x: f32, y: f32) -> Self {
        Self {
            x,
            y,
            ..Self::BLANK
        }
    }

    pub(crate) fn from_parts(
        position: LogicalPoint,
        page: u8,
        color: bool,
        uv: [f32; 4],
        texel_width: u32,
        texel_height: u32,
    ) -> Self {
        let texels = |value: u32| u8::try_from(value.min(u32::from(u8::MAX))).unwrap_or(u8::MAX);
        let quantize = |value: f32| {
            let units = (value * f32::from(GLYPH_UV_UNITS)).round();
            u16::try_from(units.clamp(0.0, f32::from(GLYPH_UV_UNITS)) as u32)
                .unwrap_or(GLYPH_UV_UNITS)
        };
        Self {
            x: position.x.value(),
            y: position.y.value(),
            page,
            gw: texels(texel_width),
            gh: texels(texel_height),
            flags: if color { GLYPH_FLAG_COLOR } else { 0 },
            uv: [
                quantize(uv[0]),
                quantize(uv[1]),
                quantize(uv[2]),
                quantize(uv[3]),
            ],
        }
    }

    pub(crate) fn is_blank(self) -> bool {
        self.flags & GLYPH_FLAG_BLANK != 0
    }

    pub(crate) fn is_color(self) -> bool {
        self.flags & GLYPH_FLAG_COLOR != 0
    }

    pub(crate) fn position(self) -> LogicalPoint {
        LogicalPoint::new(px(self.x), px(self.y))
    }

    pub(crate) fn uv(self) -> [f32; 4] {
        let unit = f32::from(GLYPH_UV_UNITS);
        self.uv.map(|value| f32::from(value) / unit)
    }

    pub(crate) fn physical_size(self) -> (f32, f32) {
        (f32::from(self.gw), f32::from(self.gh))
    }

    pub(crate) fn size(self, scale: DevicePixelRatio) -> LogicalSize {
        let (width, height) = self.physical_size();
        LogicalSize::new(
            scale.to_logical(physical_px(width)),
            scale.to_logical(physical_px(height)),
        )
    }

    pub(crate) fn tile(self, mono_generation: u32, color_generation: u32) -> AtlasTile {
        let atlas = if self.is_color() {
            AtlasKind::ColorGlyph
        } else {
            AtlasKind::Glyph
        };
        let uv = self.uv();
        AtlasTile {
            atlas,
            page: u16::from(self.page),
            u0: uv[0],
            v0: uv[1],
            u1: uv[2],
            v1: uv[3],
            generation: if atlas == AtlasKind::ColorGlyph {
                color_generation
            } else {
                mono_generation
            },
            slot: 0,
            slot_epoch: 0,
        }
    }

    pub(crate) fn positioned(
        self,
        scale: DevicePixelRatio,
        mono_generation: u32,
        color_generation: u32,
    ) -> PositionedGlyph {
        PositionedGlyph {
            tile: self.tile(mono_generation, color_generation),
            position: self.position(),
            size: self.size(scale),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Image {
    pub bounds: LogicalRect,
    pub tile: AtlasTile,
    pub modulation: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Path {
    pub bounds: LogicalRect,
    pub geometry: GeometryId,
    pub fill: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub rect: LogicalRect,
    pub offset: LogicalPoint,
    pub blur: LogicalPx,
    pub color: Color,
    pub corner_radius: [LogicalPx; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClipOp {
    Push(ClipRect),
    Pop,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipRect {
    pub rect: LogicalRect,
    pub corner_radius: [LogicalPx; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct GeometryDraw {
    pub id: GeometryId,
    pub transform: Transform,
    pub color: Color,
    pub range: Range<u32>,
}

impl GeometryDraw {
    #[must_use]
    pub fn full(id: GeometryId, transform: Transform, color: Color) -> Self {
        Self {
            id,
            transform,
            color,
            range: FULL_INDEX_RANGE,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        mem::{align_of, size_of, size_of_val},
        sync::Arc,
    };

    use super::{
        Border, CanvasDraw, ClipOp, ClipRect, GLYPH_UV_UNITS, GeometryDraw, GlyphQuad, GlyphRun,
        Gradient, GradientKind, Image, Path, PositionedGlyph, Primitive, Quad, QuadPaint, Shadow,
    };
    use crate::{
        math::{DevicePixelRatio, LogicalPoint, LogicalRect, LogicalSize, Transform, px},
        paint::{
            atlas::{AtlasKind, AtlasTile},
            canvas::{Canvas, CanvasText},
            color::Color,
            geometry::GeometryId,
        },
        text::{TextContent, TextStylePatch},
    };

    fn rect() -> LogicalRect {
        LogicalRect::new(px(0.0), px(0.0), px(16.0), px(8.0))
    }

    fn tile(atlas: AtlasKind) -> AtlasTile {
        AtlasTile {
            atlas,
            page: 0,
            u0: 0.0,
            v0: 0.0,
            u1: 0.5,
            v1: 0.5,
            generation: 1,
            slot: 0,
            slot_epoch: 0,
        }
    }

    fn geometry_id() -> GeometryId {
        GeometryId::for_test(3, 1)
    }

    fn samples() -> Vec<(&'static str, Primitive)> {
        vec![
            (
                "Quad",
                Primitive::Quad(Quad {
                    bounds: rect(),
                    corner_radius: [px(1.0), px(2.0), px(3.0), px(4.0)],
                    paint: QuadPaint::Solid {
                        fill: Color::WHITE,
                        border: Some(Border {
                            width: px(1.0),
                            color: Color::BLACK,
                        }),
                    },
                }),
            ),
            (
                "GlyphRun",
                Primitive::GlyphRun(GlyphRun {
                    color: Color::BLACK,
                    glyphs: vec![PositionedGlyph {
                        tile: tile(AtlasKind::Glyph),
                        position: LogicalPoint::new(px(1.0), px(2.0)),
                        size: LogicalSize::new(px(4.0), px(6.0)),
                    }],
                }),
            ),
            (
                "Text",
                Primitive::Text(Arc::new(CanvasText {
                    content: TextContent::new("hi", TextStylePatch::new(px(12.0))),
                    origin: LogicalPoint::new(px(1.0), px(2.0)),
                })),
            ),
            (
                "Image",
                Primitive::Image(Image {
                    bounds: rect(),
                    tile: tile(AtlasKind::Image),
                    modulation: Color::WHITE,
                }),
            ),
            (
                "Path",
                Primitive::Path(Path {
                    bounds: rect(),
                    geometry: geometry_id(),
                    fill: Color::WHITE,
                }),
            ),
            (
                "Shadow",
                Primitive::Shadow(Shadow {
                    rect: rect(),
                    offset: LogicalPoint::new(px(0.0), px(2.0)),
                    blur: px(4.0),
                    color: Color::BLACK,
                    corner_radius: [px(1.0), px(2.0), px(3.0), px(4.0)],
                }),
            ),
            (
                "Clip",
                Primitive::Clip(ClipOp::Push(ClipRect {
                    rect: rect(),
                    corner_radius: [px(0.0); 4],
                })),
            ),
            (
                "Geometry",
                Primitive::Geometry(GeometryDraw::full(
                    geometry_id(),
                    Transform::IDENTITY,
                    Color::WHITE,
                )),
            ),
            (
                "Canvas",
                Primitive::Canvas(CanvasDraw::new(Arc::new(Canvas::new(rect())))),
            ),
        ]
    }

    #[test]
    fn all_variants_clone_eq_and_debug() {
        let samples = samples();
        assert_eq!(samples.len(), 9);
        for (name, sample) in &samples {
            let clone = sample.clone();
            assert_eq!(&clone, sample, "variant {name}");
            let text = format!("{sample:?}");
            assert!(text.contains(name), "variant {name} missing from {text}");
        }
        match &samples[0].1 {
            Primitive::Quad(quad) => {
                let mut different = quad.clone();
                different.corner_radius[0] = px(99.0);
                assert_ne!(&Primitive::Quad(different), &samples[0].1);
            }
            other => panic!("expected Quad, got {other:?}"),
        }
    }

    #[test]
    fn size_budget() {
        assert_eq!(size_of::<Primitive>(), 80);
        assert!(size_of::<Primitive>() <= 128);
    }

    #[test]
    fn geometry_draw_range_is_part_of_the_value() {
        let full = GeometryDraw::full(geometry_id(), Transform::IDENTITY, Color::WHITE);
        assert_eq!(
            full.range,
            0..u32::MAX,
            "`full` 必须用整份哨兵（几何可增长）"
        );
        let mut subset = full.clone();
        subset.range = 3..9;
        assert_ne!(subset, full, "不同子区间是不同的绘制（参与相等性）");
        let mut empty = subset.clone();
        empty.range = 6..6;
        assert_ne!(empty, subset, "空区间与子区间不同");
    }

    #[test]
    fn quad_paint_encodings_are_mutually_exclusive() {
        let plain = QuadPaint::Solid {
            fill: Color::WHITE,
            border: None,
        };
        let bordered = QuadPaint::Solid {
            fill: Color::WHITE,
            border: Some(Border {
                width: px(1.0),
                color: Color::BLACK,
            }),
        };
        let gradient = QuadPaint::Gradient(Gradient {
            from: Color::WHITE,
            to: Color::BLACK,
            kind: GradientKind::Horizontal,
        });
        assert_ne!(plain, bordered);
        assert_ne!(bordered, gradient);
        assert_ne!(plain, gradient);
        assert!(format!("{plain:?}").contains("Solid"));
        assert!(format!("{gradient:?}").contains("Gradient"));
        match gradient {
            QuadPaint::Solid { .. } => panic!("expected gradient"),
            QuadPaint::Gradient(Gradient { kind, .. }) => {
                assert_eq!(kind, GradientKind::Horizontal)
            }
        }
    }

    #[test]
    fn shadow_keeps_unoffset_rect() {
        let rect = LogicalRect::new(px(4.0), px(4.0), px(8.0), px(8.0));
        let shadow = Shadow {
            rect,
            offset: LogicalPoint::new(px(10.0), px(20.0)),
            blur: px(2.0),
            color: Color::BLACK,
            corner_radius: [px(0.0); 4],
        };
        assert_eq!(shadow.rect, rect);
    }

    #[test]
    fn gradient_kind_has_three_distinct_variants() {
        let kinds = [
            GradientKind::Horizontal,
            GradientKind::Vertical,
            GradientKind::Radial,
        ];
        for (index, left) in kinds.iter().enumerate() {
            for right in &kinds[index + 1..] {
                assert_ne!(left, right);
            }
            assert!(!format!("{left:?}").is_empty());
        }
        assert_eq!(format!("{:?}", GradientKind::Radial), "Radial");
    }

    #[test]
    fn clip_op_push_pop_roundtrip() {
        let clip = ClipRect {
            rect: rect(),
            corner_radius: [px(2.0), px(0.0), px(2.0), px(0.0)],
        };
        assert_eq!(ClipOp::Push(clip), ClipOp::Push(clip));
        assert_ne!(ClipOp::Pop, ClipOp::Push(clip));
        let other = ClipRect {
            rect: rect(),
            corner_radius: [px(0.0); 4],
        };
        assert_ne!(ClipOp::Push(clip), ClipOp::Push(other));
        assert!(format!("{:?}", ClipOp::Push(clip)).contains("Push"));
        assert!(format!("{:?}", ClipOp::Pop).contains("Pop"));
    }

    #[test]
    fn glyph_quad_is_twenty_bytes() {
        assert_eq!(size_of::<GlyphQuad>(), 20, "紧凑字形数据必须是 20 B");
        assert_eq!(align_of::<GlyphQuad>(), 4);
        assert!(
            size_of::<GlyphQuad>() * 2 < size_of::<PositionedGlyph>() * 2,
            "20 B/字形必须显著小于 48 B/字形"
        );
        let quads: Arc<[GlyphQuad]> = vec![GlyphQuad::BLANK; 512].into();
        assert_eq!(
            size_of_val(&*quads),
            512 * 20,
            "run 级 Arc 只按 20 B/字形计费"
        );
    }

    #[test]
    fn glyph_quad_uv_quantization_is_exact_on_the_page_ladder() {
        for extent in [512u32, 1024, 2048] {
            for texel in [0u32, 1, 7, 33, 511] {
                if texel >= extent {
                    continue;
                }
                let uv = texel as f32 / extent as f32;
                let units = uv * f32::from(GLYPH_UV_UNITS);
                assert_eq!(
                    units.fract(),
                    0.0,
                    "extent={extent} texel={texel} 必须落在 1/2048 UV 网格上：{units}"
                );
                assert_eq!(
                    units.round() as u32 * extent,
                    texel * u32::from(GLYPH_UV_UNITS),
                    "1/2048 网格上的 UV 必须能无损还原到纹素"
                );
            }
        }
    }

    #[test]
    fn glyph_quad_roundtrips_position_size_page_and_kind() {
        let position = LogicalPoint::new(px(12.5), px(-3.25));
        let scale = DevicePixelRatio::new(2.0).expect("positive scale");
        let uv = [64.0 / 1024.0, 128.0 / 1024.0, 80.0 / 1024.0, 144.0 / 1024.0];
        let quad = GlyphQuad::from_parts(position, 3, true, uv, 16, 16);

        assert_eq!(quad.position(), position);
        assert_eq!(quad.page, 3);
        assert!(quad.is_color());
        assert!(!quad.is_blank());
        assert_eq!((quad.gw, quad.gh), (16, 16));
        assert_eq!(quad.uv(), uv);
        let size = quad.size(scale);
        assert_eq!(size.width.value(), 8.0, "16 物理 px / DPR 2 = 8 逻辑 px");
        assert_eq!(size.height.value(), 8.0);
        let positioned = quad.positioned(scale, 7, 9);
        assert_eq!(positioned.tile.atlas, AtlasKind::ColorGlyph);
        assert_eq!(positioned.tile.page, 3);
        assert_eq!(positioned.tile.generation, 9);
        assert_eq!(positioned.tile.uv(), uv);
        assert_eq!(positioned.position, position);
        assert_eq!(positioned.size, size);
    }

    #[test]
    fn glyph_quad_blank_placeholders_do_not_change_geometry() {
        let placeholder = GlyphQuad::blank(4.0, 9.0);
        assert!(placeholder.is_blank());
        assert!(!placeholder.is_color());
        assert_eq!(placeholder.position(), LogicalPoint::new(px(4.0), px(9.0)));
        assert_eq!(placeholder.uv(), [0.0; 4]);
        assert_eq!(
            placeholder.physical_size(),
            (0.0, 0.0),
            "空白占位没有纹理尺寸"
        );
        assert_ne!(
            placeholder.flags,
            GlyphQuad::from_parts(
                LogicalPoint::new(px(4.0), px(9.0)),
                0,
                false,
                [0.0, 0.0, 0.5, 0.5],
                4,
                4
            )
            .flags,
            "空白占位必须与真实字形区分"
        );
    }

    #[test]
    fn glyph_quad_page_and_size_saturate_instead_of_wrapping() {
        let quad = GlyphQuad::from_parts(
            LogicalPoint::ZERO,
            255,
            false,
            [0.0, 0.0, 1.0, 1.0],
            2048,
            300,
        );
        assert_eq!((quad.gw, quad.gh), (255, 255), "超过 255 px 的字形必须饱和");
        assert_eq!(quad.page, 255);
        assert_eq!(
            quad.uv(),
            [0.0, 0.0, 1.0, 1.0],
            "uv 在 2048 网格上是精确的，不随尺寸饱和"
        );
    }
}
