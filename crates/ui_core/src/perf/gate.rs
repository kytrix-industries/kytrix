use std::sync::atomic::{AtomicBool, Ordering};

static CLIP_PRECOMPOSE: AtomicBool = AtomicBool::new(true);

pub fn set_clip_precompose(enabled: bool) {
    CLIP_PRECOMPOSE.store(enabled, Ordering::Relaxed);
}

pub(crate) fn clip_precompose() -> bool {
    CLIP_PRECOMPOSE.load(Ordering::Relaxed)
}
