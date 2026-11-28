use crate::node::id::NodeId;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusOrigin {
    Sequential,
    Directional,
    Pointer,
    #[default]
    Programmatic,
    Popup,
    WindowActivation,
    Accessibility,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusOptions {
    pub visible: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusRecord {
    node: Option<NodeId>,
    active_descendant: Option<NodeId>,
    origin: FocusOrigin,
    visible: bool,
    forced: Option<bool>,
}
