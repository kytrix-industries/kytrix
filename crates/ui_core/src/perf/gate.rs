use std::sync::atomic::{AtomicBool, Ordering};

static SOLID_FAST_PATH: AtomicBool = AtomicBool::new(true);

pub fn set_solid_fast_path(enabled: bool) {
    SOLID_FAST_PATH.store(enabled, Ordering::Relaxed);
}

pub(crate) fn solid_fast_path() -> bool {
    SOLID_FAST_PATH.load(Ordering::Relaxed)
}
