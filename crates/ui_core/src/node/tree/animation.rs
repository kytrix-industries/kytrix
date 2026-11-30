use super::NodeTree;
use crate::{node::id::NodeId, paint::color::Color};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AnimatedPaint {
    pub opacity: f32,
    pub fill: Option<Color>,
}

impl Default for AnimatedPaint {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            fill: None,
        }
    }
}

#[cfg(test)]
impl AnimatedPaint {
    pub(crate) fn is_default(self) -> bool {
        self.opacity == 1.0 && self.fill.is_none()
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

pub(crate) fn reset_at(tree: &mut NodeTree, index: usize) {
    if let Some(slot) = tree.animated_paint.get_mut(index) {
        *slot = AnimatedPaint::default();
    }
}

#[cfg(test)]
pub(crate) fn is_default_at(tree: &NodeTree, index: usize) -> bool {
    at(tree, index).is_default()
}
