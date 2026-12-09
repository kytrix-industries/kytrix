use accesskit::TreeUpdate;

use crate::a11y::A11yProjector;

#[derive(Default)]
pub struct MacOsA11yBridge {
    active: bool,
}

impl MacOsA11yBridge {
    pub fn sync_activation(&self, projector: &mut A11yProjector) {
        if self.active && !projector.is_active() {
            projector.activate();
        }
    }

    pub fn push_update(&mut self, _update: TreeUpdate) {}
}
