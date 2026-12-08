use super::{LayerScale, NodeTree, PopupTransform};
use crate::{
    math::{LogicalPoint, Vec2},
    node::id::NodeId,
    paint::color::Color,
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct PaintExtra {
    animated_scale: Vec2,
    animated_translate: LogicalPoint,
    animated_rotation: f32,
    animated_fill: Option<Color>,
    animated_border: Option<Color>,
    animated_foreground: Option<Color>,
    layer_scale: Option<LayerScale>,
    popup: Option<PopupTransform>,
}

impl Default for PaintExtra {
    fn default() -> Self {
        Self {
            animated_scale: Vec2::ONE,
            animated_translate: LogicalPoint::ZERO,
            animated_rotation: 0.0,
            animated_fill: None,
            animated_border: None,
            animated_foreground: None,
            layer_scale: None,
            popup: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PaintTraits {
    flags: u16,
    animated_opacity: f32,
    extra: Option<Box<PaintExtra>>,
}

impl Default for PaintTraits {
    fn default() -> Self {
        Self {
            flags: 0,
            animated_opacity: 1.0,
            extra: None,
        }
    }
}

impl PaintTraits {
    pub(crate) const ANIM_SCALE: u16 = 1 << 1;
    pub(crate) const ANIM_TRANSLATE: u16 = 1 << 2;
    pub(crate) const ANIM_FILL: u16 = 1 << 3;
    pub(crate) const ANIM_ROTATION: u16 = 1 << 4;
    pub(crate) const LAYER_SCALE: u16 = 1 << 5;
    pub(crate) const POPUP: u16 = 1 << 6;
    pub(crate) const ANIM_BORDER: u16 = 1 << 7;
    pub(crate) const ANIM_FOREGROUND: u16 = 1 << 8;
    pub(crate) const VISUAL: u16 = Self::ANIM_SCALE | Self::ANIM_TRANSLATE | Self::LAYER_SCALE;

    #[must_use]
    pub(crate) fn flags(&self) -> u16 {
        self.flags
    }

    #[must_use]
    pub(crate) fn animated_opacity(&self) -> f32 {
        self.animated_opacity
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_default(&self) -> bool {
        self.flags == 0 && self.animated_opacity == 1.0
    }

    #[must_use]
    pub(crate) fn animated_scale(&self) -> Vec2 {
        if self.flags & Self::ANIM_SCALE == 0 {
            return Vec2::ONE;
        }
        self.extra
            .as_deref()
            .map_or(Vec2::ONE, |extra| extra.animated_scale)
    }

    #[must_use]
    pub(crate) fn animated_translate(&self) -> LogicalPoint {
        if self.flags & Self::ANIM_TRANSLATE == 0 {
            return LogicalPoint::ZERO;
        }
        self.extra
            .as_deref()
            .map_or(LogicalPoint::ZERO, |extra| extra.animated_translate)
    }

    #[must_use]
    pub(crate) fn animated_rotation(&self) -> f32 {
        if self.flags & Self::ANIM_ROTATION == 0 {
            return 0.0;
        }
        self.extra
            .as_deref()
            .map_or(0.0, |extra| extra.animated_rotation)
    }

    #[must_use]
    pub(crate) fn animated_fill(&self) -> Option<Color> {
        if self.flags & Self::ANIM_FILL == 0 {
            return None;
        }
        self.extra.as_deref().and_then(|extra| extra.animated_fill)
    }

    #[must_use]
    pub(crate) fn animated_border(&self) -> Option<Color> {
        if self.flags & Self::ANIM_BORDER == 0 {
            return None;
        }
        self.extra
            .as_deref()
            .and_then(|extra| extra.animated_border)
    }

    #[must_use]
    pub(crate) fn animated_foreground(&self) -> Option<Color> {
        if self.flags & Self::ANIM_FOREGROUND == 0 {
            return None;
        }
        self.extra
            .as_deref()
            .and_then(|extra| extra.animated_foreground)
    }

    #[must_use]
    pub(crate) fn layer_scale(&self) -> Option<LayerScale> {
        if self.flags & Self::LAYER_SCALE == 0 {
            return None;
        }
        self.extra.as_deref().and_then(|extra| extra.layer_scale)
    }

    #[must_use]
    pub(crate) fn popup(&self) -> Option<PopupTransform> {
        if self.flags & Self::POPUP == 0 {
            return None;
        }
        self.extra.as_deref().and_then(|extra| extra.popup)
    }

    fn set_animated_scale(&mut self, scale: Vec2) {
        if scale == Vec2::ONE {
            self.flags &= !Self::ANIM_SCALE;
            if let Some(extra) = self.extra.as_mut() {
                extra.animated_scale = Vec2::ONE;
            }
            self.prune();
            return;
        }
        self.flags |= Self::ANIM_SCALE;
        self.extra_mut().animated_scale = scale;
    }

    fn set_animated_translate(&mut self, translate: LogicalPoint) {
        if translate == LogicalPoint::ZERO {
            self.flags &= !Self::ANIM_TRANSLATE;
            if let Some(extra) = self.extra.as_mut() {
                extra.animated_translate = LogicalPoint::ZERO;
            }
            self.prune();
            return;
        }
        self.flags |= Self::ANIM_TRANSLATE;
        self.extra_mut().animated_translate = translate;
    }

    fn set_animated_rotation(&mut self, rotation: f32) {
        if rotation == 0.0 {
            self.flags &= !Self::ANIM_ROTATION;
            if let Some(extra) = self.extra.as_mut() {
                extra.animated_rotation = 0.0;
            }
            self.prune();
            return;
        }
        self.flags |= Self::ANIM_ROTATION;
        self.extra_mut().animated_rotation = rotation;
    }

    fn set_animated_fill(&mut self, fill: Option<Color>) {
        match fill {
            Some(color) => {
                self.flags |= Self::ANIM_FILL;
                self.extra_mut().animated_fill = Some(color);
            }
            None => {
                self.flags &= !Self::ANIM_FILL;
                if let Some(extra) = self.extra.as_mut() {
                    extra.animated_fill = None;
                }
                self.prune();
            }
        }
    }

    fn set_animated_border(&mut self, border: Option<Color>) {
        match border {
            Some(color) => {
                self.flags |= Self::ANIM_BORDER;
                self.extra_mut().animated_border = Some(color);
            }
            None => {
                self.flags &= !Self::ANIM_BORDER;
                if let Some(extra) = self.extra.as_mut() {
                    extra.animated_border = None;
                }
                self.prune();
            }
        }
    }

    fn set_animated_foreground(&mut self, foreground: Option<Color>) {
        match foreground {
            Some(color) => {
                self.flags |= Self::ANIM_FOREGROUND;
                self.extra_mut().animated_foreground = Some(color);
            }
            None => {
                self.flags &= !Self::ANIM_FOREGROUND;
                if let Some(extra) = self.extra.as_mut() {
                    extra.animated_foreground = None;
                }
                self.prune();
            }
        }
    }

    fn set_layer_scale(&mut self, value: Option<LayerScale>) {
        match value {
            Some(layer) => {
                self.flags |= Self::LAYER_SCALE;
                self.extra_mut().layer_scale = Some(layer);
            }
            None => {
                self.flags &= !Self::LAYER_SCALE;
                if let Some(extra) = self.extra.as_mut() {
                    extra.layer_scale = None;
                }
                self.prune();
            }
        }
    }

    fn take_layer_scale(&mut self) -> Option<LayerScale> {
        let layer = self.layer_scale();
        self.flags &= !Self::LAYER_SCALE;
        if let Some(extra) = self.extra.as_mut() {
            extra.layer_scale = None;
        }
        self.prune();
        layer
    }

    pub(crate) fn set_popup(&mut self, value: Option<PopupTransform>) {
        match value {
            Some(popup) => {
                self.flags |= Self::POPUP;
                self.extra_mut().popup = Some(popup);
            }
            None => {
                self.flags &= !Self::POPUP;
                if let Some(extra) = self.extra.as_mut() {
                    extra.popup = None;
                }
                self.prune();
            }
        }
    }

    fn extra_mut(&mut self) -> &mut PaintExtra {
        self.extra
            .get_or_insert_with(|| Box::new(PaintExtra::default()))
    }

    fn prune(&mut self) {
        if self.flags == 0 && self.animated_opacity == 1.0 {
            self.extra = None;
        }
    }
}

#[must_use]
pub(crate) fn at(tree: &NodeTree, index: usize) -> &PaintTraits {
    static DEFAULT: PaintTraits = PaintTraits {
        flags: 0,
        animated_opacity: 1.0,
        extra: None,
    };
    tree.paint_traits.get(index).unwrap_or(&DEFAULT)
}

pub(crate) fn at_mut(tree: &mut NodeTree, index: usize) -> &mut PaintTraits {
    if tree.paint_traits.len() <= index {
        tree.paint_traits
            .resize_with(index + 1, PaintTraits::default);
    }
    &mut tree.paint_traits[index]
}

#[must_use]
pub(crate) fn opacity_at(tree: &NodeTree, index: usize) -> f32 {
    at(tree, index).animated_opacity()
}

#[must_use]
pub(crate) fn fill_at(tree: &NodeTree, index: usize) -> Option<Color> {
    at(tree, index).animated_fill()
}

#[must_use]
pub(crate) fn border_at(tree: &NodeTree, index: usize) -> Option<Color> {
    at(tree, index).animated_border()
}

#[must_use]
pub(crate) fn foreground_at(tree: &NodeTree, index: usize) -> Option<Color> {
    at(tree, index).animated_foreground()
}

#[must_use]
pub(crate) fn translate_at(tree: &NodeTree, index: usize) -> LogicalPoint {
    at(tree, index).animated_translate()
}

#[must_use]
pub(crate) fn scale_at(tree: &NodeTree, index: usize) -> Vec2 {
    at(tree, index).animated_scale()
}

#[must_use]
pub(crate) fn rotation_at(tree: &NodeTree, index: usize) -> f32 {
    at(tree, index).animated_rotation()
}

pub(crate) fn set_opacity(tree: &mut NodeTree, node: NodeId, opacity: f32) {
    at_mut(tree, node.index() as usize).animated_opacity = opacity;
}

pub(crate) fn set_fill(tree: &mut NodeTree, node: NodeId, fill: Option<Color>) {
    at_mut(tree, node.index() as usize).set_animated_fill(fill);
}

pub(crate) fn set_border(tree: &mut NodeTree, node: NodeId, border: Option<Color>) {
    at_mut(tree, node.index() as usize).set_animated_border(border);
}

pub(crate) fn set_foreground(tree: &mut NodeTree, node: NodeId, foreground: Option<Color>) {
    at_mut(tree, node.index() as usize).set_animated_foreground(foreground);
}

pub(crate) fn set_translate(tree: &mut NodeTree, node: NodeId, translate: LogicalPoint) -> bool {
    let index = node.index() as usize;
    if translate_at(tree, index) == translate {
        return false;
    }
    at_mut(tree, index).set_animated_translate(translate);
    true
}

pub(crate) fn set_scale(tree: &mut NodeTree, node: NodeId, scale: Vec2) -> bool {
    let index = node.index() as usize;
    if scale_at(tree, index) == scale {
        return false;
    }
    at_mut(tree, index).set_animated_scale(scale);
    true
}

pub(crate) fn set_rotation(tree: &mut NodeTree, node: NodeId, rotation: f32) -> bool {
    let index = node.index() as usize;
    if rotation_at(tree, index) == rotation {
        return false;
    }
    at_mut(tree, index).set_animated_rotation(rotation);
    true
}

#[must_use]
pub(crate) fn layer_scale(tree: &NodeTree, node: NodeId) -> Option<LayerScale> {
    at(tree, node.index() as usize).layer_scale()
}

pub(crate) fn set_layer_scale(tree: &mut NodeTree, node: NodeId, value: Option<LayerScale>) {
    at_mut(tree, node.index() as usize).set_layer_scale(value);
}

pub(crate) fn reset_at(tree: &mut NodeTree, index: usize) {
    if let Some(slot) = tree.paint_traits.get_mut(index) {
        *slot = PaintTraits::default();
    }
}

#[must_use]
pub(crate) fn take_layer_scale(tree: &mut NodeTree, index: usize) -> Option<LayerScale> {
    tree.paint_traits
        .get_mut(index)
        .and_then(PaintTraits::take_layer_scale)
}
