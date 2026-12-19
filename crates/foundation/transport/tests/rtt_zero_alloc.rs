use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use transport::rtt::{RttFilter, WsRttAction, WsRttConfig, WsRttProber};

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
fn rtt_filter_and_ws_prober_perform_zero_heap_allocations() {
    let base = Instant::now();
    let mut filter = RttFilter::new();
    let warmup = filter.push(20, base);
    assert_eq!(warmup, 20);
    assert_eq!(filter.current(base, Duration::from_secs(45)), Some(20));

    let before_filter = ALLOCATIONS.load(Ordering::SeqCst);
    let mut now = base;
    for i in 0u32..10_000 {
        now += Duration::from_millis(10);
        let sample = 15 + (i % 25);
        let median = filter.push(sample, now);
        let current = filter.current(now, Duration::from_secs(45));
        black_box((median, current));
        if i % 250 == 249 {
            filter.reset();
        }
    }
    let after_filter = ALLOCATIONS.load(Ordering::SeqCst);
    assert_eq!(
        after_filter - before_filter,
        0,
        "RttFilter::push/current/reset must perform zero heap allocations"
    );

    let cfg = WsRttConfig {
        unsupported_threshold: 1,
        ..WsRttConfig::market_default()
    };
    let mut prober = WsRttProber::new(cfg, 0x1234_5678_9ABC_DEF0, base);
    let (warm_act, _) = prober.poll_action(base);
    if let WsRttAction::SendPing(tok) = warm_act {
        prober.mark_ping_sent(tok, base);
        let _ = prober.on_pong(&tok, base + Duration::from_millis(12));
    }
    prober.reset(base);

    let before_prober = ALLOCATIONS.load(Ordering::SeqCst);
    let mut t = base;
    for i in 0u32..10_000 {
        let (action, update) = prober.poll_action(t);
        black_box(update);
        if let WsRttAction::SendPing(token) = action {
            prober.mark_ping_sent(token, t);
            prober.on_non_pong_frame();
            if i % 7 == 0 {
                t += cfg.pong_timeout;
                let (fb_action, fb_update) = prober.poll_action(t);
                black_box(fb_update);
                if matches!(fb_action, WsRttAction::TriggerFallbackProbe) {
                    let fb = prober.on_fallback_rtt(18 + (i % 10), t);
                    black_box(fb);
                }
            } else {
                t += Duration::from_millis(10 + u64::from(i % 20));
                let pong = prober.on_pong(&token, t);
                black_box(pong);
            }
        }
        if let Some(deadline) = prober.next_deadline() {
            t = deadline;
        } else {
            t += Duration::from_secs(10);
        }
        if i % 200 == 199 {
            prober.reset(t);
        }
    }
    let after_prober = ALLOCATIONS.load(Ordering::SeqCst);
    assert_eq!(
        after_prober - before_prober,
        0,
        "WsRttProber hot path and state transitions must perform zero heap allocations"
    );
}
