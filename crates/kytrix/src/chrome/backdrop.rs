use std::{sync::Arc, time::Duration};

use jiff::{Timestamp, tz::TimeZone};
use tokio::{runtime::Handle, time::MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use ui::{
    app::Window,
    runtime::types::Dispatcher,
    style::CanvasBackdrop,
    theme::{Theme, ThemeConfig},
};

pub const FROST_EDGE_HEIGHT_PX: f32 = ui::theme::FROST_EDGE_HEIGHT_PX;
pub const BACKDROP_QUANTIZE_SECS: i64 = ui::theme::BACKDROP_QUANTIZE_SECS;

pub fn evaluate_circadian_backdrop(now: Timestamp, tz: &TimeZone, theme: &Theme) -> CanvasBackdrop {
    let zoned = now.to_zoned(tz.clone());
    let raw_secs = i64::from(zoned.hour().max(0)) * 3600
        + i64::from(zoned.minute().max(0)) * 60
        + i64::from(zoned.second().max(0));
    let quantize = theme.circadian.quantize_secs.max(1);
    let quantized_secs = (raw_secs / quantize) * quantize;
    theme.circadian_backdrop(quantized_secs as f32 / 60.0)
}

pub struct CircadianBackdropController {
    clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    tz: TimeZone,
    last_bucket: Option<i64>,
    last_theme: Option<ThemeConfig>,
    cancel: CancellationToken,
}

impl CircadianBackdropController {
    pub fn new(
        runtime: &Handle,
        dispatcher: Dispatcher,
        clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
        tz: TimeZone,
    ) -> Self {
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let task_clock = Arc::clone(&clock);
        let mut last_bucket = task_clock().as_second().div_euclid(BACKDROP_QUANTIZE_SECS);
        runtime.spawn(async move {
            let mut ticker =
                tokio::time::interval(Duration::from_secs(BACKDROP_QUANTIZE_SECS as u64));
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                tokio::select! {
                    () = task_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        let bucket = task_clock().as_second().div_euclid(BACKDROP_QUANTIZE_SECS);
                        if bucket != last_bucket {
                            last_bucket = bucket;
                            dispatcher.wake();
                        }
                    }
                }
            }
        });
        Self {
            clock,
            tz,
            last_bucket: None,
            last_theme: None,
            cancel,
        }
    }

    pub fn sync(&mut self, window: &mut Window, theme: &Theme) {
        let now = (self.clock)();
        let quantize = theme.circadian.quantize_secs.max(1);
        let bucket = now.as_second().div_euclid(quantize);
        if self.last_bucket == Some(bucket) && self.last_theme == Some(theme.config) {
            return;
        }
        self.last_bucket = Some(bucket);
        self.last_theme = Some(theme.config);
        window.set_clear_color(theme.palette.canvas);
        window.set_canvas_backdrop(Some(evaluate_circadian_backdrop(now, &self.tz, theme)));
    }
}

impl Drop for CircadianBackdropController {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
