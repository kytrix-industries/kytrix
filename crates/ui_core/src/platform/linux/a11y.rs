use accesskit::TreeUpdate;

use crate::a11y::A11yProjector;

#[derive(Default)]
pub struct WaylandA11yBridge {
    active: bool,
}

impl WaylandA11yBridge {
    pub fn sync_activation(&self, projector: &mut A11yProjector) {
        if self.active && !projector.is_active() {
            projector.activate();
        }
    }

    pub fn push_update(&mut self, _update: TreeUpdate) {}
}
