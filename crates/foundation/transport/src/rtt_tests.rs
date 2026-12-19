use std::time::{Duration, Instant};

use proptest::prelude::*;

use crate::rtt::{RttFilter, WsRttAction, WsRttCapability, WsRttConfig, WsRttProber, WsRttUpdate};

fn exact_sorted_median(window: &[u32]) -> u32 {
    let mut sorted = window.to_vec();
    sorted.sort_unstable();
    match sorted.len() {
        1 => sorted[0],
        2 => ((u64::from(sorted[0]) + u64::from(sorted[1])) / 2) as u32,
        3 => sorted[1],
        4 => ((u64::from(sorted[1]) + u64::from(sorted[2])) / 2) as u32,
        5 => sorted[2],
        _ => unreachable!(),
    }
}

fn for_each_permutation_5<F: FnMut(&[u32; 5])>(items: [u32; 5], mut f: F) {
    let mut a = items;
    let mut c = [0usize; 5];
    f(&a);
    let mut i = 0usize;
    while i < 5 {
        if c[i] < i {
            if i.is_multiple_of(2) {
                a.swap(0, i);
            } else {
                a.swap(c[i], i);
            }
            f(&a);
            c[i] += 1;
            i = 0;
        } else {
            c[i] = 0;
            i += 1;
        }
    }
}

proptest! {
    #[test]
    fn proptest_rtt_filter_matches_exact_sorted_median(
        samples in prop::collection::vec(
            prop_oneof![Just(0u32), Just(u32::MAX), any::<u32>()],
            1..64
        )
    ) {
        let mut filter = RttFilter::new();
        let mut now = Instant::now();
        let mut history = Vec::new();
        for sample in samples {
            now += Duration::from_millis(5);
            history.push(sample);
            let start = history.len().saturating_sub(5);
            let expected = exact_sorted_median(&history[start..]);
            let actual = filter.push(sample, now);
            prop_assert_eq!(actual, expected);
            prop_assert_eq!(filter.len(), history.len().min(5));
            prop_assert_eq!(filter.current(now, Duration::from_secs(45)), Some(expected));
        }
    }
}

#[test]
fn rtt_filter_all_120_permutations_spike_immunity_and_staleness() {
    let mut distinct_count = 0usize;
    let now = Instant::now();
    for_each_permutation_5([10, 20, 30, 40, 50], |perm| {
        distinct_count += 1;
        let mut filter = RttFilter::default();
        assert!(filter.is_empty());
        assert_eq!(filter.len(), 0);
        assert_eq!(filter.last_sample_at(), None);
        let mut last = 0;
        for (idx, &v) in perm.iter().enumerate() {
            last = filter.push(v, now + Duration::from_millis(idx as u64));
        }
        assert_eq!(last, 30);
        assert_eq!(filter.len(), 5);
        assert!(!filter.is_empty());
    });
    assert_eq!(distinct_count, 120);

    let mut dup_count = 0usize;
    for_each_permutation_5([15, 20, 20, 50, 50], |perm| {
        dup_count += 1;
        let mut filter = RttFilter::new();
        let mut last = 0;
        for &v in perm {
            last = filter.push(v, now);
        }
        assert_eq!(last, 20);
    });
    assert_eq!(dup_count, 120);

    let mut spike = RttFilter::new();
    for (idx, v) in [20u32, 22, 21, 10_000, 23].into_iter().enumerate() {
        let m = spike.push(v, now + Duration::from_millis(idx as u64));
        if idx == 4 {
            assert_eq!(m, 22);
        }
    }
    let last_at = spike.last_sample_at().unwrap();
    let stale_after = Duration::from_secs(45);
    assert_eq!(
        spike.current(
            last_at + stale_after - Duration::from_millis(1),
            stale_after
        ),
        Some(22)
    );
    assert_eq!(spike.current(last_at + stale_after, stale_after), None);

    let mut overflow_safe = RttFilter::new();
    assert_eq!(overflow_safe.push(u32::MAX, now), u32::MAX);
    assert_eq!(overflow_safe.push(u32::MAX, now), u32::MAX);
    assert_eq!(overflow_safe.push(0, now), u32::MAX);
    assert_eq!(overflow_safe.push(0, now), (u64::from(u32::MAX) / 2) as u32);
    assert_eq!(overflow_safe.push(0, now), 0);

    overflow_safe.reset();
    assert!(overflow_safe.is_empty());
    assert_eq!(overflow_safe.len(), 0);
    assert_eq!(overflow_safe.last_sample_at(), None);
    assert_eq!(overflow_safe.current(now, stale_after), None);
}

#[test]
fn ws_rtt_prober_initial_ping_matching_and_changed_suppression() {
    assert_eq!(WsRttConfig::default(), WsRttConfig::market_default());
    let strict = WsRttConfig::strict_cloud(Duration::from_secs(15), Duration::from_secs(10));
    assert!(strict.strict_rfc6455_liveness);
    assert_eq!(strict.probe_interval, Duration::from_secs(15));
    assert_eq!(strict.pong_timeout, Duration::from_secs(10));

    let t0 = Instant::now();
    let seed = 0x1122_3344_5566_7788_u64;
    let expected_tag = ((seed >> 32) as u32) ^ (seed as u32);
    let mut prober = WsRttProber::new(WsRttConfig::market_default(), seed, t0);
    assert_eq!(prober.capability(), WsRttCapability::Unknown);
    assert_eq!(prober.current_rtt(t0), None);
    assert_eq!(prober.next_deadline(), Some(t0));

    prober.on_non_pong_frame();
    assert_eq!(
        prober.on_pong(&[0; 8], t0),
        WsRttUpdate {
            rtt_ms: None,
            changed: false
        }
    );

    let (action, update) = prober.poll_action(t0);
    assert_eq!(
        update,
        WsRttUpdate {
            rtt_ms: None,
            changed: false
        }
    );
    let token1 = match action {
        WsRttAction::SendPing(tok) => tok,
        other => panic!("expected SendPing, got {other:?}"),
    };
    assert_eq!(&token1[..4], &expected_tag.to_be_bytes());
    assert_eq!(&token1[4..], &1u32.to_be_bytes());

    prober.mark_ping_sent(token1, t0);
    assert_eq!(prober.next_deadline(), Some(t0 + Duration::from_secs(5)));
    assert_eq!(
        prober.poll_action(t0 + Duration::from_secs(1)),
        (
            WsRttAction::None,
            WsRttUpdate {
                rtt_ms: None,
                changed: false
            }
        )
    );

    assert_eq!(
        prober.on_pong(&[1, 2, 3], t0 + Duration::from_millis(10)),
        WsRttUpdate {
            rtt_ms: None,
            changed: false
        }
    );
    let mut bad_token = token1;
    bad_token[7] ^= 0x01;
    assert_eq!(
        prober.on_pong(&bad_token, t0 + Duration::from_millis(10)),
        WsRttUpdate {
            rtt_ms: None,
            changed: false
        }
    );
    assert_eq!(prober.capability(), WsRttCapability::Unknown);

    let t_pong1 = t0 + Duration::from_millis(24);
    assert_eq!(
        prober.on_pong(&token1, t_pong1),
        WsRttUpdate {
            rtt_ms: Some(24),
            changed: true
        }
    );
    assert_eq!(prober.capability(), WsRttCapability::Supported);
    assert_eq!(prober.current_rtt(t_pong1), Some(24));

    let next_due = prober.next_deadline().unwrap();
    assert!(next_due >= t_pong1 + Duration::from_millis(8500));
    assert!(next_due <= t_pong1 + Duration::from_millis(11500));

    let (action2, update2) = prober.poll_action(next_due);
    assert!(!update2.changed);
    let token2 = match action2 {
        WsRttAction::SendPing(tok) => tok,
        other => panic!("expected second SendPing, got {other:?}"),
    };
    assert_eq!(&token2[4..], &2u32.to_be_bytes());
    prober.mark_ping_sent(token2, next_due);

    let t_pong2 = next_due + Duration::from_millis(24);
    assert_eq!(
        prober.on_pong(&token2, t_pong2),
        WsRttUpdate {
            rtt_ms: Some(24),
            changed: false
        }
    );
}

#[test]
fn ws_rtt_prober_fallback_dead_connection_strict_and_expiry() {
    let t0 = Instant::now();
    let cfg = WsRttConfig {
        unsupported_threshold: 2,
        ..WsRttConfig::market_default()
    };
    let mut active = WsRttProber::new(cfg, 42, t0);
    let WsRttAction::SendPing(tok1) = active.poll_action(t0).0 else {
        panic!("expected ping 1");
    };
    active.mark_ping_sent(tok1, t0);
    active.on_non_pong_frame();
    let t1 = t0 + cfg.pong_timeout;
    let WsRttAction::SendPing(tok2) = active.poll_action(t1).0 else {
        panic!("expected retry ping 2 before unsupported");
    };
    assert_ne!(tok1, tok2);
    assert_eq!(active.capability(), WsRttCapability::Unknown);

    active.mark_ping_sent(tok2, t1);
    active.on_non_pong_frame();
    let t2 = t1 + cfg.pong_timeout;
    assert_eq!(active.poll_action(t2).0, WsRttAction::TriggerFallbackProbe);
    assert_eq!(active.capability(), WsRttCapability::Unsupported);
    assert_eq!(active.next_deadline(), None);
    assert_eq!(
        active.poll_action(t2 + Duration::from_secs(1)).0,
        WsRttAction::None
    );

    let t3 = t2 + Duration::from_millis(30);
    assert_eq!(
        active.on_fallback_rtt(30, t3),
        WsRttUpdate {
            rtt_ms: Some(30),
            changed: true
        }
    );
    let fb_due = active.next_deadline().unwrap();
    assert!(fb_due >= t3 + Duration::from_millis(12_750));
    assert!(fb_due <= t3 + Duration::from_millis(17_250));

    assert_eq!(
        active.poll_action(fb_due).0,
        WsRttAction::TriggerFallbackProbe
    );
    let t4 = fb_due + Duration::from_millis(50);
    assert_eq!(
        active.on_fallback_failed(t4),
        WsRttUpdate {
            rtt_ms: Some(30),
            changed: false
        }
    );
    let stale_at = t3 + cfg.stale_after;
    assert_eq!(
        active.poll_action(stale_at),
        (
            WsRttAction::TriggerFallbackProbe,
            WsRttUpdate {
                rtt_ms: None,
                changed: true
            }
        )
    );
    assert_eq!(active.current_rtt(stale_at), None);
    let stale_fail = stale_at + Duration::from_secs(1);
    assert_eq!(
        active.on_fallback_failed(stale_fail),
        WsRttUpdate {
            rtt_ms: None,
            changed: false
        }
    );

    let mut silent = WsRttProber::new(cfg, 99, t0);
    let WsRttAction::SendPing(s_tok) = silent.poll_action(t0).0 else {
        panic!("expected silent ping");
    };
    silent.mark_ping_sent(s_tok, t0);
    assert_eq!(
        silent.poll_action(t0 + cfg.pong_timeout).0,
        WsRttAction::DeadConnection
    );

    let mut supported_then_dead = WsRttProber::new(cfg, 100, t0);
    let WsRttAction::SendPing(p1) = supported_then_dead.poll_action(t0).0 else {
        panic!("expected ping");
    };
    supported_then_dead.mark_ping_sent(p1, t0);
    assert!(
        supported_then_dead
            .on_pong(&p1, t0 + Duration::from_millis(5))
            .changed
    );
    let next_p2 = supported_then_dead.next_deadline().unwrap();
    let WsRttAction::SendPing(p2) = supported_then_dead.poll_action(next_p2).0 else {
        panic!("expected ping 2");
    };
    supported_then_dead.mark_ping_sent(p2, next_p2);
    supported_then_dead.on_non_pong_frame();
    assert_eq!(
        supported_then_dead
            .poll_action(next_p2 + cfg.pong_timeout)
            .0,
        WsRttAction::DeadConnection
    );

    let mut strict = WsRttProber::new(
        WsRttConfig::strict_cloud(Duration::from_secs(15), Duration::from_secs(10)),
        7,
        t0,
    );
    let WsRttAction::SendPing(st_tok) = strict.poll_action(t0).0 else {
        panic!("expected strict ping");
    };
    strict.mark_ping_sent(st_tok, t0);
    strict.on_non_pong_frame();
    assert_eq!(
        strict.poll_action(t0 + Duration::from_secs(10)).0,
        WsRttAction::DeadConnection
    );
}

#[test]
fn ws_rtt_prober_reset_jitter_bounds_and_deadlines() {
    let t0 = Instant::now();
    let cfg = WsRttConfig {
        initial_delay: Duration::from_millis(50),
        probe_interval: Duration::from_secs(10),
        jitter_pct: 15,
        ..WsRttConfig::market_default()
    };
    let mut prober = WsRttProber::new(cfg, 0xCAFE_BABE_0000_0001, t0);
    assert_eq!(prober.next_deadline(), Some(t0 + Duration::from_millis(50)));
    assert_eq!(prober.poll_action(t0).0, WsRttAction::None);

    let mut intervals = Vec::with_capacity(200);
    let mut cur = t0 + Duration::from_millis(50);
    for _ in 0..200 {
        let WsRttAction::SendPing(tok) = prober.poll_action(cur).0 else {
            panic!("expected ping");
        };
        prober.mark_ping_sent(tok, cur);
        let pong_at = cur + Duration::from_millis(12);
        let _ = prober.on_pong(&tok, pong_at);
        let deadline = prober.next_deadline().unwrap();
        let wait = deadline.duration_since(pong_at);
        assert!(wait >= Duration::from_millis(8500));
        assert!(wait <= Duration::from_millis(11500));
        intervals.push(wait);
        cur = deadline;
    }
    let min_i = *intervals.iter().min().unwrap();
    let max_i = *intervals.iter().max().unwrap();
    assert!(max_i > min_i);

    let before_reset_tag = {
        let WsRttAction::SendPing(tok) = prober.poll_action(cur).0 else {
            panic!("expected ping before reset");
        };
        u32::from_be_bytes([tok[0], tok[1], tok[2], tok[3]])
    };
    prober.reset(cur);
    assert_eq!(prober.capability(), WsRttCapability::Unknown);
    assert_eq!(prober.current_rtt(cur), None);
    let t_after_reset = cur + cfg.initial_delay;
    let WsRttAction::SendPing(after_tok) = prober.poll_action(t_after_reset).0 else {
        panic!("expected ping after reset");
    };
    let after_reset_tag =
        u32::from_be_bytes([after_tok[0], after_tok[1], after_tok[2], after_tok[3]]);
    assert_eq!(after_reset_tag, before_reset_tag.wrapping_add(1));
    assert_eq!(&after_tok[4..], &1u32.to_be_bytes());

    let no_jitter_cfg = WsRttConfig {
        jitter_pct: 0,
        ..WsRttConfig::market_default()
    };
    let mut no_jitter = WsRttProber::new(no_jitter_cfg, 1, t0);
    let WsRttAction::SendPing(nj_tok) = no_jitter.poll_action(t0).0 else {
        panic!("expected ping");
    };
    no_jitter.mark_ping_sent(nj_tok, t0);
    let _ = no_jitter.on_pong(&nj_tok, t0 + Duration::from_millis(5));
    assert_eq!(
        no_jitter.next_deadline(),
        Some(t0 + Duration::from_millis(5) + Duration::from_secs(10))
    );

    let clamped_cfg = WsRttConfig {
        jitter_pct: 90,
        probe_interval: Duration::from_secs(10),
        ..WsRttConfig::market_default()
    };
    let mut clamped = WsRttProber::new(clamped_cfg, 2, t0);
    let WsRttAction::SendPing(cl_tok) = clamped.poll_action(t0).0 else {
        panic!("expected ping");
    };
    clamped.mark_ping_sent(cl_tok, t0);
    let _ = clamped.on_pong(&cl_tok, t0 + Duration::from_millis(5));
    let cl_wait = clamped
        .next_deadline()
        .unwrap()
        .duration_since(t0 + Duration::from_millis(5));
    assert!(cl_wait >= Duration::from_millis(5000));
    assert!(cl_wait <= Duration::from_millis(15000));
}
