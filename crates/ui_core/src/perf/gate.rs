use std::sync::atomic::{AtomicBool, Ordering};

static SOLID_FAST_PATH: AtomicBool = AtomicBool::new(true);

static ROUNDED_FAST_PATH: AtomicBool = AtomicBool::new(true);

static SHADOW_FAST_PATH: AtomicBool = AtomicBool::new(true);

static CLIP_SINGLE_ITEM: AtomicBool = AtomicBool::new(true);

static CLIP_INTERP: AtomicBool = AtomicBool::new(true);

static TEXT_RUN_INTERP: AtomicBool = AtomicBool::new(true);

static CLIP_PRECOMPOSE: AtomicBool = AtomicBool::new(true);

static CLIP_TABLE_RESET: AtomicBool = AtomicBool::new(false);

pub fn set_solid_fast_path(enabled: bool) {
    SOLID_FAST_PATH.store(enabled, Ordering::Relaxed);
}

pub(crate) fn solid_fast_path() -> bool {
    SOLID_FAST_PATH.load(Ordering::Relaxed)
}

pub fn set_rounded_fast_path(enabled: bool) {
    ROUNDED_FAST_PATH.store(enabled, Ordering::Relaxed);
}

pub(crate) fn rounded_fast_path() -> bool {
    ROUNDED_FAST_PATH.load(Ordering::Relaxed)
}

pub fn set_shadow_fast_path(enabled: bool) {
    SHADOW_FAST_PATH.store(enabled, Ordering::Relaxed);
}

pub(crate) fn shadow_fast_path() -> bool {
    SHADOW_FAST_PATH.load(Ordering::Relaxed)
}

pub fn set_clip_single_item(enabled: bool) {
    CLIP_SINGLE_ITEM.store(enabled, Ordering::Relaxed);
}

pub(crate) fn clip_single_item() -> bool {
    CLIP_SINGLE_ITEM.load(Ordering::Relaxed)
}

pub fn set_clip_interp(enabled: bool) {
    CLIP_INTERP.store(enabled, Ordering::Relaxed);
}

pub(crate) fn clip_interp_fast_path() -> bool {
    CLIP_INTERP.load(Ordering::Relaxed)
}

pub fn set_text_run_interp(enabled: bool) {
    TEXT_RUN_INTERP.store(enabled, Ordering::Relaxed);
}

pub(crate) fn text_run_interp() -> bool {
    TEXT_RUN_INTERP.load(Ordering::Relaxed)
}

pub fn set_clip_precompose(enabled: bool) {
    CLIP_PRECOMPOSE.store(enabled, Ordering::Relaxed);
}

pub(crate) fn clip_precompose() -> bool {
    CLIP_PRECOMPOSE.load(Ordering::Relaxed)
}

pub fn request_clip_table_reset() {
    CLIP_TABLE_RESET.store(true, Ordering::Relaxed);
}

pub(crate) fn take_clip_table_reset() -> bool {
    CLIP_TABLE_RESET.swap(false, Ordering::Relaxed)
}
