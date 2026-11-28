use crate::node::id::NodeId;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusPaint {
    pub target: Option<NodeId>,
    pub visible: bool,
}
