use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use i18n::{
    catalog::{I18n, StaticEntry},
    locale::Locale,
    t,
    template::StaticTemplate,
    translate::Translate,
};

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
        "yaml static lookup must perform zero heap allocations"
    );

    const EN_STATIC: &[StaticEntry] = &[StaticEntry {
        key: "long.message",
        template: StaticTemplate::Static(
            "This is a compile-time static translation string exceeding 23 inline bytes",
        ),
    }];
    const ZH_STATIC: &[StaticEntry] = &[StaticEntry {
        key: "long.message",
        template: StaticTemplate::Static(
            "这是一段编译期静态生成的超长本地化文本内容超过二十三字节",
        ),
    }];

    let static_catalog = Arc::new(I18n::from_static(EN_STATIC, ZH_STATIC));
    let static_translate = Translate::new(Arc::clone(&static_catalog), Locale::En);
    let static_warmup = t!(static_translate, "long.message");
    assert!(static_warmup.len() > 23);

    let before_static = ALLOCATIONS.load(Ordering::SeqCst);
    for _ in 0..1000 {
        let text = t!(static_translate, "long.message");
        assert_eq!(text.as_str(), static_warmup.as_str());
        assert_eq!(
            static_translate.try_text("long.message").as_deref(),
            Some(static_warmup.as_str())
        );
        assert_eq!(
            static_catalog
                .format(Locale::En, "long.message", &[("unused", &42)])
                .as_str(),
            static_warmup.as_str()
        );
    }
    static_translate.set_locale(Locale::ZhCn);
    for _ in 0..1000 {
        let text = t!(static_translate, "long.message");
        assert!(text.len() > 23);
        assert_eq!(
            static_catalog
                .try_text(Locale::ZhCn, "long.message")
                .as_deref(),
            Some(text.as_str())
        );
    }
    let after_static = ALLOCATIONS.load(Ordering::SeqCst);
    assert_eq!(
        after_static - before_static,
        0,
        "compile-time static catalog lookup must perform zero heap allocations"
    );
}
