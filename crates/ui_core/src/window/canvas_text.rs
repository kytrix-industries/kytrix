use std::rc::Rc;

use crate::text::ShapedLine;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CanvasTextKey {
    pub canvas_generation: u32,
    pub font_stack_version: u32,
    pub dpr_bits: u32,
    pub atlas_epoch: u32,
    pub color_atlas_epoch: u32,
    pub glyph_eviction_epoch: u32,
}

pub(crate) struct ResolvedCanvasText {
    pub key: CanvasTextKey,
    pub lines: Vec<Rc<ShapedLine>>,
    pub pending: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GlyphAtlases {
    pub mono_epoch: u32,
    pub color_epoch: u32,
}

impl GlyphAtlases {
    pub(crate) fn line_is_live(&self, line: &ShapedLine) -> bool {
        line.atlas_generation == self.mono_epoch && line.color_atlas_generation == self.color_epoch
    }

    pub(crate) fn lines_are_live(&self, lines: &[Rc<ShapedLine>]) -> bool {
        lines.iter().all(|line| self.line_is_live(line))
    }
}

pub(crate) fn lines_are_live(lines: &[Rc<ShapedLine>], atlases: GlyphAtlases) -> bool {
    atlases.lines_are_live(lines)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::GlyphAtlases;
    use crate::{
        math::{DevicePixelRatio, LogicalPoint, px},
        paint::{
            atlas::{AtlasKind, AtlasTile},
            color::Color,
            primitive::GlyphQuad,
        },
        text::{ShapedGlyphRun, ShapedLine, ShapedTextItem, ShapedTextLine},
    };

    fn line_with_epochs(glyph_epoch: u32, color_epoch: u32) -> ShapedLine {
        let quad = GlyphQuad::from_parts(
            LogicalPoint::ZERO,
            0,
            false,
            AtlasTile {
                atlas: AtlasKind::Glyph,
                page: 0,
                u0: 0.0,
                v0: 0.0,
                u1: 0.5,
                v1: 0.5,
                generation: 1,
                slot: 0,
                slot_epoch: 0,
            }
            .uv(),
            8,
            8,
        );
        ShapedLine {
            text: smol_str::SmolStr::new_static("ab"),
            lines: vec![ShapedTextLine {
                text_range: 0..2,
                baseline: px(12.0),
                line_top: px(0.0),
                line_height: px(16.0),
                advance: px(20.0),
                items: vec![ShapedTextItem::GlyphRun(ShapedGlyphRun::new(
                    Color::BLACK,
                    0..2,
                    vec![quad].into(),
                ))],
                decorations: Vec::new(),
                backgrounds: Vec::new(),
            }],
            width: px(20.0),
            height: px(16.0),
            first_baseline: Some(px(12.0)),
            atlas_generation: glyph_epoch,
            color_atlas_generation: color_epoch,
            font_stack_version: 1,
            scale: DevicePixelRatio::ONE,
        }
    }

    #[test]
    fn a_color_atlas_epoch_change_alone_breaks_line_liveness() {
        let line = line_with_epochs(4, 2);
        let live = GlyphAtlases {
            mono_epoch: 4,
            color_epoch: 2,
        };
        assert!(live.line_is_live(&line), "两个 epoch 都匹配时必须可用");
        let color_moved = GlyphAtlases {
            mono_epoch: 4,
            color_epoch: 3,
        };
        assert!(
            !color_moved.line_is_live(&line),
            "仅彩色 epoch 变化也必须判定行不可用"
        );
        let mut updated = line;
        updated.color_atlas_generation = 3;
        assert!(color_moved.line_is_live(&updated));
    }

    #[test]
    fn a_glyph_atlas_epoch_change_alone_breaks_line_liveness() {
        let line = line_with_epochs(4, 2);
        let live = GlyphAtlases {
            mono_epoch: 4,
            color_epoch: 2,
        };
        assert!(live.line_is_live(&line));
        let mono_moved = GlyphAtlases {
            mono_epoch: 5,
            color_epoch: 2,
        };
        assert!(
            !mono_moved.line_is_live(&line),
            "单色 epoch 变化必须让行不可用（保守：页表结构变化就换代）"
        );
        let mut updated = line;
        updated.atlas_generation = 5;
        assert!(mono_moved.line_is_live(&updated));
    }

    #[test]
    fn lines_are_live_checks_every_line() {
        let atlases = GlyphAtlases {
            mono_epoch: 1,
            color_epoch: 1,
        };
        let live_line = line_with_epochs(1, 1);
        let mut stale = live_line.clone();
        stale.color_atlas_generation = 2;
        assert!(!atlases.lines_are_live(&[Rc::new(live_line), Rc::new(stale)]));
    }
}
