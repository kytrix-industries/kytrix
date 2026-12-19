use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RttFilter {
    samples: [u32; 5],
    len: u8,
    cursor: u8,
    cached_median: u32,
    last_sample_at: Option<Instant>,
}

impl Default for RttFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl RttFilter {
    pub const fn new() -> Self {
        Self {
            samples: [0; 5],
            len: 0,
            cursor: 0,
            cached_median: 0,
            last_sample_at: None,
        }
    }

    pub fn push(&mut self, sample_ms: u32, now: Instant) -> u32 {
        self.samples[usize::from(self.cursor)] = sample_ms;
        self.cursor = (self.cursor + 1) % 5;
        self.len = (self.len + 1).min(5);
        self.last_sample_at = Some(now);

        let mut x = self.samples;
        let median = match self.len {
            1 => x[0],
            2 => ((u64::from(x[0]) + u64::from(x[1])) / 2) as u32,
            3 => {
                cmp_swap(&mut x, 0, 1);
                cmp_swap(&mut x, 1, 2);
                cmp_swap(&mut x, 0, 1);
                x[1]
            }
            4 => {
                cmp_swap(&mut x, 0, 1);
                cmp_swap(&mut x, 2, 3);
                cmp_swap(&mut x, 0, 2);
                cmp_swap(&mut x, 1, 3);
                cmp_swap(&mut x, 1, 2);
                ((u64::from(x[1]) + u64::from(x[2])) / 2) as u32
            }
            _ => {
                cmp_swap(&mut x, 0, 1);
                cmp_swap(&mut x, 2, 3);
                if x[0] > x[2] {
                    x.swap(0, 2);
                    x.swap(1, 3);
                }
                cmp_swap(&mut x, 1, 4);
                if x[1] > x[2] {
                    x[1].min(x[3])
                } else {
                    x[2].min(x[4])
                }
            }
        };

        self.cached_median = median;
        median
    }

    pub fn current(&self, now: Instant, stale_after: Duration) -> Option<u32> {
        if self.len > 0
            && self
                .last_sample_at
                .is_some_and(|t| now.saturating_duration_since(t) < stale_after)
        {
            Some(self.cached_median)
        } else {
            None
        }
    }

    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn last_sample_at(&self) -> Option<Instant> {
        self.last_sample_at
    }

    pub fn reset(&mut self) {
        self.samples = [0; 5];
        self.len = 0;
        self.cursor = 0;
        self.cached_median = 0;
        self.last_sample_at = None;
    }
}

#[inline]
fn cmp_swap(x: &mut [u32; 5], a: usize, b: usize) {
    if x[a] > x[b] {
        x.swap(a, b);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WsRttConfig {
    pub initial_delay: Duration,
    pub probe_interval: Duration,
    pub jitter_pct: u8,
    pub pong_timeout: Duration,
    pub unsupported_threshold: u8,
    pub stale_after: Duration,
    pub fallback_interval: Duration,
    pub strict_rfc6455_liveness: bool,
}

impl Default for WsRttConfig {
    fn default() -> Self {
        Self::market_default()
    }
}

impl WsRttConfig {
    pub const fn market_default() -> Self {
        Self {
            initial_delay: Duration::ZERO,
            probe_interval: Duration::from_secs(10),
            jitter_pct: 15,
            pong_timeout: Duration::from_secs(5),
            unsupported_threshold: 2,
            stale_after: Duration::from_secs(45),
            fallback_interval: Duration::from_secs(15),
            strict_rfc6455_liveness: false,
        }
    }

    pub const fn strict_cloud(probe_interval: Duration, pong_timeout: Duration) -> Self {
        Self {
            initial_delay: Duration::ZERO,
            probe_interval,
            jitter_pct: 15,
            pong_timeout,
            unsupported_threshold: 1,
            stale_after: Duration::from_secs(45),
            fallback_interval: Duration::from_secs(15),
            strict_rfc6455_liveness: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WsRttCapability {
    Unknown,
    Supported,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WsRttAction {
    None,
    SendPing([u8; 8]),
    TriggerFallbackProbe,
    DeadConnection,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WsRttUpdate {
    pub rtt_ms: Option<u32>,
    pub changed: bool,
}

#[derive(Clone, Copy, Debug)]
struct InflightPing {
    token: [u8; 8],
    sent_at: Instant,
    deadline: Instant,
    saw_other_frame: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct WsRttProber {
    config: WsRttConfig,
    filter: RttFilter,
    capability: WsRttCapability,
    conn_tag: u32,
    seq: u32,
    prng: u64,
    inflight: Option<InflightPing>,
    fallback_inflight: bool,
    consecutive_active_timeouts: u8,
    next_probe_at: Option<Instant>,
    prev_published_rtt: Option<u32>,
}

impl WsRttProber {
    pub fn new(config: WsRttConfig, seed: u64, now: Instant) -> Self {
        let conn_tag = ((seed >> 32) as u32) ^ (seed as u32);
        Self {
            config,
            filter: RttFilter::new(),
            capability: WsRttCapability::Unknown,
            conn_tag,
            seq: 1,
            prng: seed,
            inflight: None,
            fallback_inflight: false,
            consecutive_active_timeouts: 0,
            next_probe_at: Some(now + config.initial_delay),
            prev_published_rtt: None,
        }
    }

    pub const fn capability(&self) -> WsRttCapability {
        self.capability
    }

    pub fn current_rtt(&self, now: Instant) -> Option<u32> {
        self.filter.current(now, self.config.stale_after)
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        let probe_deadline = self.inflight.map(|p| p.deadline).or(self.next_probe_at);
        let stale_deadline = if self.prev_published_rtt.is_some() {
            self.filter
                .last_sample_at()
                .map(|t| t + self.config.stale_after)
        } else {
            None
        };
        match (probe_deadline, stale_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    pub fn on_non_pong_frame(&mut self) {
        if let Some(inflight) = &mut self.inflight {
            inflight.saw_other_frame = true;
        }
    }

    pub fn mark_ping_sent(&mut self, token: [u8; 8], sent_at: Instant) {
        self.inflight = Some(InflightPing {
            token,
            sent_at,
            deadline: sent_at + self.config.pong_timeout,
            saw_other_frame: false,
        });
        self.next_probe_at = None;
    }

    pub fn on_pong(&mut self, payload: &[u8], now: Instant) -> WsRttUpdate {
        let Some(inflight) = self.inflight else {
            return WsRttUpdate {
                rtt_ms: self.prev_published_rtt,
                changed: false,
            };
        };
        if payload.len() != 8 || payload != inflight.token {
            return WsRttUpdate {
                rtt_ms: self.prev_published_rtt,
                changed: false,
            };
        }

        self.inflight = None;
        self.capability = WsRttCapability::Supported;
        self.consecutive_active_timeouts = 0;

        let sample_ms = u32::try_from(now.saturating_duration_since(inflight.sent_at).as_millis())
            .unwrap_or(u32::MAX);
        let next_rtt = Some(self.filter.push(sample_ms, now));
        let delay = self.jittered(self.config.probe_interval);
        self.next_probe_at = Some(now + delay);

        let changed = self.prev_published_rtt != next_rtt;
        self.prev_published_rtt = next_rtt;
        WsRttUpdate {
            rtt_ms: next_rtt,
            changed,
        }
    }

    pub fn poll_action(&mut self, now: Instant) -> (WsRttAction, WsRttUpdate) {
        let update = self.check_stale(now);

        if let Some(inflight) = self.inflight {
            if now < inflight.deadline {
                return (WsRttAction::None, update);
            }
            self.inflight = None;
            if self.config.strict_rfc6455_liveness
                || self.capability == WsRttCapability::Supported
                || !inflight.saw_other_frame
            {
                return (WsRttAction::DeadConnection, update);
            }
            self.consecutive_active_timeouts = self.consecutive_active_timeouts.saturating_add(1);
            if self.consecutive_active_timeouts >= self.config.unsupported_threshold.max(1) {
                self.capability = WsRttCapability::Unsupported;
                self.fallback_inflight = true;
                self.next_probe_at = None;
                return (WsRttAction::TriggerFallbackProbe, update);
            }
            let token = self.next_token();
            return (WsRttAction::SendPing(token), update);
        }

        if self.next_probe_at.is_some_and(|t| now >= t) {
            match self.capability {
                WsRttCapability::Unknown | WsRttCapability::Supported => {
                    self.next_probe_at = None;
                    let token = self.next_token();
                    return (WsRttAction::SendPing(token), update);
                }
                WsRttCapability::Unsupported => {
                    if !self.fallback_inflight {
                        self.fallback_inflight = true;
                        self.next_probe_at = None;
                        return (WsRttAction::TriggerFallbackProbe, update);
                    }
                }
            }
        }

        (WsRttAction::None, update)
    }

    pub fn on_fallback_rtt(&mut self, sample_ms: u32, now: Instant) -> WsRttUpdate {
        self.fallback_inflight = false;
        let next_rtt = Some(self.filter.push(sample_ms, now));
        let delay = self.jittered(self.config.fallback_interval);
        self.next_probe_at = Some(now + delay);

        let changed = self.prev_published_rtt != next_rtt;
        self.prev_published_rtt = next_rtt;
        WsRttUpdate {
            rtt_ms: next_rtt,
            changed,
        }
    }

    pub fn on_fallback_failed(&mut self, now: Instant) -> WsRttUpdate {
        self.fallback_inflight = false;
        let delay = self.jittered(self.config.fallback_interval);
        self.next_probe_at = Some(now + delay);
        self.check_stale(now)
    }

    pub fn reset(&mut self, now: Instant) {
        self.filter.reset();
        self.capability = WsRttCapability::Unknown;
        self.inflight = None;
        self.fallback_inflight = false;
        self.consecutive_active_timeouts = 0;
        self.prev_published_rtt = None;
        self.conn_tag = self.conn_tag.wrapping_add(1);
        self.seq = 1;
        self.next_probe_at = Some(now + self.config.initial_delay);
    }

    fn check_stale(&mut self, now: Instant) -> WsRttUpdate {
        if self.prev_published_rtt.is_some() && self.current_rtt(now).is_none() {
            self.prev_published_rtt = None;
            WsRttUpdate {
                rtt_ms: None,
                changed: true,
            }
        } else {
            WsRttUpdate {
                rtt_ms: self.prev_published_rtt,
                changed: false,
            }
        }
    }

    fn next_token(&mut self) -> [u8; 8] {
        let mut token = [0u8; 8];
        token[..4].copy_from_slice(&self.conn_tag.to_be_bytes());
        token[4..].copy_from_slice(&self.seq.to_be_bytes());
        self.seq = self.seq.wrapping_add(1);
        token
    }

    fn next_u64(&mut self) -> u64 {
        self.prng = self.prng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.prng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn jittered(&mut self, base: Duration) -> Duration {
        let pct = u128::from(self.config.jitter_pct.min(50));
        if pct == 0 {
            return base;
        }
        let base_ms = base.as_millis();
        let min_ms = base_ms * (100 - pct) / 100;
        let max_ms = base_ms * (100 + pct) / 100;
        let span = max_ms - min_ms + 1;
        let offset = u128::from(self.next_u64()) % span;
        let ms = u64::try_from(min_ms + offset).unwrap_or(u64::MAX);
        Duration::from_millis(ms)
    }
}
