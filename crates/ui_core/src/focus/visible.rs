use super::{modality::Modality, record::FocusOrigin};
use crate::node::{id::NodeId, tree::NodeTree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusStyle {
    pub focused: bool,
    pub visible: bool,
    pub within: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusPaint {
    pub target: Option<NodeId>,
    pub visible: bool,
}

pub(crate) fn style(
    tree: &NodeTree,
    node: NodeId,
    target: Option<NodeId>,
    visible: bool,
) -> FocusStyle {
    let within = target.is_some_and(|target| target == node || tree.is_ancestor(node, target));
    FocusStyle {
        focused: target == Some(node),
        visible,
        within,
    }
}

pub(crate) fn derive(
    tree: &NodeTree,
    target: Option<NodeId>,
    forced: Option<bool>,
    modality: &Modality,
) -> bool {
    if let Some(value) = forced {
        return value;
    }
    target.is_some_and(|node| tree.editable(node).is_some())
        || modality.last_user_origin() != Some(FocusOrigin::Pointer)
        || modality.had_keyboard_event()
}

pub(crate) fn ring_host(tree: &NodeTree, target: NodeId) -> Option<NodeId> {
    let mut cursor = Some(target);
    while let Some(node) = cursor {
        let slot = tree.get(node).ok()?;
        if slot.style_patch().focus_ring.is_some() {
            return Some(node);
        }
        cursor = tree.parent(node);
    }
    None
}
