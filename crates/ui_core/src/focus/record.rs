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
    epoch: u64,
}

impl FocusRecord {
    #[must_use]
    pub(crate) fn node(&self) -> Option<NodeId> {
        self.node
    }

    #[must_use]
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    pub(crate) fn bump_epoch(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
    }

    #[must_use]
    pub(crate) fn active_descendant(&self) -> Option<NodeId> {
        self.active_descendant
    }

    #[must_use]
    pub(crate) fn origin(&self) -> FocusOrigin {
        self.origin
    }

    #[must_use]
    pub(crate) fn visible(&self) -> bool {
        self.visible
    }

    #[must_use]
    pub(crate) fn forced(&self) -> Option<bool> {
        self.forced
    }

    pub(crate) fn set_node(&mut self, node: Option<NodeId>) {
        self.node = node;
    }

    pub(crate) fn set_active_descendant(&mut self, active_descendant: Option<NodeId>) {
        self.active_descendant = active_descendant;
    }

    pub(crate) fn set_origin(&mut self, origin: FocusOrigin) {
        self.origin = origin;
    }

    pub(crate) fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    pub(crate) fn set_forced(&mut self, forced: Option<bool>) {
        self.forced = forced;
    }
}
