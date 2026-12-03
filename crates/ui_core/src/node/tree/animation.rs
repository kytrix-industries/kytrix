use super::NodeTree;
use crate::{
    math::{LogicalPoint, Vec2},
    node::id::NodeId,
    paint::color::Color,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AnimatedPaint {
    pub opacity: f32,
    pub fill: Option<Color>,
    pub translate: LogicalPoint,
    pub scale: Vec2,
}

impl Default for AnimatedPaint {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            fill: None,
            translate: LogicalPoint::ZERO,
            scale: Vec2::ONE,
        }
    }
}

#[cfg(test)]
impl AnimatedPaint {
    pub(crate) fn is_default(self) -> bool {
        self.opacity == 1.0
            && self.fill.is_none()
            && self.translate == LogicalPoint::ZERO
            && self.scale == Vec2::ONE
    }
}
fn grow(tree: &mut NodeTree, index: usize) {
    let len = index + 1;
    if tree.animated_paint.len() < len {
        tree.animated_paint.resize(len, AnimatedPaint::default());
    }
}

pub(crate) fn at(tree: &NodeTree, index: usize) -> AnimatedPaint {
    tree.animated_paint.get(index).copied().unwrap_or_default()
}

pub(crate) fn opacity_at(tree: &NodeTree, index: usize) -> f32 {
    at(tree, index).opacity
}

pub(crate) fn fill_at(tree: &NodeTree, index: usize) -> Option<Color> {
    at(tree, index).fill
}

pub(crate) fn translate_at(tree: &NodeTree, index: usize) -> LogicalPoint {
    at(tree, index).translate
}

pub(crate) fn scale_at(tree: &NodeTree, index: usize) -> Vec2 {
    at(tree, index).scale
}

pub(crate) fn set_opacity(tree: &mut NodeTree, node: NodeId, value: f32) {
    let index = node.index() as usize;
    grow(tree, index);
    tree.animated_paint[index].opacity = value;
}

pub(crate) fn set_fill(tree: &mut NodeTree, node: NodeId, value: Option<Color>) {
    let index = node.index() as usize;
    grow(tree, index);
    tree.animated_paint[index].fill = value;
}

pub(crate) fn set_translate(tree: &mut NodeTree, node: NodeId, value: LogicalPoint) -> bool {
    let index = node.index() as usize;
    grow(tree, index);
    let slot = &mut tree.animated_paint[index];
    if slot.translate == value {
        return false;
    }
    slot.translate = value;
    true
}

pub(crate) fn set_scale(tree: &mut NodeTree, node: NodeId, value: Vec2) -> bool {
    let index = node.index() as usize;
    grow(tree, index);
    let slot = &mut tree.animated_paint[index];
    if slot.scale == value {
        return false;
    }
    slot.scale = value;
    true
}

pub(crate) fn reset_at(tree: &mut NodeTree, index: usize) {
    if let Some(slot) = tree.animated_paint.get_mut(index) {
        *slot = AnimatedPaint::default();
    }
}

#[cfg(test)]
pub(crate) fn is_default_at(tree: &NodeTree, index: usize) -> bool {
    at(tree, index).is_default()
}
