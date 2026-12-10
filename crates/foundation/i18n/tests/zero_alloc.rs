use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use i18n::{I18n, Locale, Translate, t};

struct CountingAlloc;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn static_translation_lookup_performs_zero_heap_allocations() {
    let en = "long:\n  message: \"This is a long static translation string exceeding 23 inline bytes\"\n";
    let zh = "long:\n  message: \"这是一段超过二十三字节的静态本地化长文本内容\"\n";
    let catalog = Arc::new(I18n::from_yaml(en, zh).unwrap());
    let translate = Translate::new(catalog, Locale::En);

    let warmup = t!(translate, "long.message");
    assert!(warmup.len() > 23);

    let before = ALLOCATIONS.load(Ordering::SeqCst);
    for _ in 0..1000 {
        let text = t!(translate, "long.message");
        assert_eq!(text.as_str(), warmup.as_str());
    }
    let after = ALLOCATIONS.load(Ordering::SeqCst);
    assert_eq!(
        after - before,
        0,
        "static lookup must perform zero heap allocations"
    );
}
