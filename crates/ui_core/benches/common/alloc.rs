use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

use ui_core::perf::memory::CountingAllocator;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static ALLOC_CALLS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllocCounters {
    pub alloc_calls: u64,
    pub alloc_bytes: u64,
}

impl AllocCounters {
    pub fn delta(self, before: Self) -> Self {
        Self {
            alloc_calls: self.alloc_calls.saturating_sub(before.alloc_calls),
            alloc_bytes: self.alloc_bytes.saturating_sub(before.alloc_bytes),
        }
    }

    pub fn per(self, count: u64) -> (u64, u64) {
        if count == 0 {
            return (0, 0);
        }
        (self.alloc_calls / count, self.alloc_bytes / count)
    }
}

pub fn activate() {
    ACTIVE.store(true, Ordering::Relaxed);
}

pub fn snapshot() -> Option<AllocCounters> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    Some(AllocCounters {
        alloc_calls: ALLOC_CALLS.load(Ordering::Relaxed),
        alloc_bytes: ALLOC_BYTES.load(Ordering::Relaxed),
    })
}

pub struct BenchAllocator {
    inner: CountingAllocator<System>,
}

impl BenchAllocator {
    pub const fn new() -> Self {
        Self {
            inner: CountingAllocator::new(System),
        }
    }
}

impl Default for BenchAllocator {
    fn default() -> Self {
        Self::new()
    }
}

unsafe impl GlobalAlloc for BenchAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { self.inner.alloc(layout) };
        if !pointer.is_null() {
            record(layout.size() as u64);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { self.inner.dealloc(pointer, layout) };
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { self.inner.alloc_zeroed(layout) };
        if !pointer.is_null() {
            record(layout.size() as u64);
        }
        pointer
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let fresh = unsafe { self.inner.realloc(pointer, layout, new_size) };
        if !fresh.is_null() {
            let grown = new_size.saturating_sub(layout.size());
            if grown > 0 {
                record(grown as u64);
            }
        }
        fresh
    }
}

fn record(bytes: u64) {
    if ACTIVE.load(Ordering::Relaxed) {
        ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}
