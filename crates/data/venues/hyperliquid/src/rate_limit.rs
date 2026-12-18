use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use market_model::error::MarketError;
use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

use crate::config::RateLimitConfig;

pub(crate) const WEIGHT_LIGHT: u32 = 2;
pub(crate) const WEIGHT_HEAVY: u32 = 20;

struct BucketState {
    available: f64,
    last_refill: Instant,
}

pub(crate) struct RateLimiter {
    config: RateLimitConfig,
    capacity: f64,
    refill_per_sec: f64,
    state: Mutex<BucketState>,
    jitter_seq: AtomicU64,
}

impl RateLimiter {
    pub(crate) fn new(config: RateLimitConfig) -> Self {
        let capacity = config.capacity.max(1) as f64;
        let interval_secs = config.refill_interval.as_secs_f64().max(0.001);
        Self {
            config,
            capacity,
            refill_per_sec: capacity / interval_secs,
            state: Mutex::new(BucketState {
                available: capacity,
                last_refill: Instant::now(),
            }),
            jitter_seq: AtomicU64::new(0),
        }
    }

    pub(crate) const fn max_retries(&self) -> u32 {
        self.config.max_retries
    }

    pub(crate) fn retry_delay(&self, attempt: u32, retry_after_header: Option<&str>) -> Duration {
        if let Some(secs) = retry_after_header.and_then(|v| v.trim().parse::<u64>().ok()) {
            return Duration::from_secs(secs).min(self.config.max_retry_delay);
        }
        let shift = attempt.min(16);
        let base = self.config.base_retry_delay.saturating_mul(1u32 << shift);
        let jitter_step = (self.jitter_seq.fetch_add(1, Ordering::Relaxed) % 4) as u32;
        let jitter = (self.config.base_retry_delay / 8).saturating_mul(jitter_step);
        base.saturating_add(jitter).min(self.config.max_retry_delay)
    }

    pub(crate) async fn acquire(
        &self,
        weight: u32,
        cancel: &CancellationToken,
    ) -> Result<(), MarketError> {
        let needed = (weight as f64).min(self.capacity);
        loop {
            if cancel.is_cancelled() {
                return Err(MarketError::Cancelled);
            }
            let wait = {
                let mut guard = self.state.lock();
                let now = Instant::now();
                let elapsed = now.duration_since(guard.last_refill).as_secs_f64();
                guard.available =
                    (guard.available + elapsed * self.refill_per_sec).min(self.capacity);
                guard.last_refill = now;
                if guard.available >= needed {
                    guard.available -= needed;
                    return Ok(());
                }
                let deficit = needed - guard.available;
                Duration::from_secs_f64((deficit / self.refill_per_sec).max(0.001))
            };
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(MarketError::Cancelled),
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }
}
