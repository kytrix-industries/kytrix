use crate::node::id::NodeId;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusBehavior {
    #[default]
    Never,
    Programmatic,
    Tab,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusDelegate {
    Auto,
    Node(NodeId),
}
