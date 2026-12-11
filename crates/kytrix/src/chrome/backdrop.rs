use std::{sync::Arc, time::Duration};

use jiff::{Timestamp, tz::TimeZone};
use tokio::{runtime::Handle, time::MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use ui::{
    app::Window,
    color::{Color, ColorSpace},
    math::{Vec2, px},
    runtime::types::Dispatcher,
    style::{AmbientSpotlight, CanvasBackdrop, ProgressiveFrost},
};

pub const FROST_EDGE_HEIGHT_PX: f32 = 48.0;
pub const BACKDROP_QUANTIZE_SECS: i64 = 15;

const TRANSITION_WINDOW_MIN: f32 = 30.0;
const HALF_WINDOW_MIN: f32 = 15.0;
const DAY_START_MIN: f32 = 9.0 * 60.0;
const EVENING_START_MIN: f32 = 18.0 * 60.0;
const MINUTES_PER_DAY: f32 = 24.0 * 60.0;

#[derive(Clone, Copy)]
struct LightingPreset {
    spot_color: Color,
    core_intensity: f32,
    glow_intensity: f32,
    falloff_power: f32,
    frost_tint: Color,
}

const fn srgb8(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color::srgb(
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    )
}

const DAY_GLACIER_BLUE: LightingPreset = LightingPreset {
    spot_color: srgb8(0x48, 0xBF, 0xFF, 0xFF),
    core_intensity: 0.21,
    glow_intensity: 0.17,
    falloff_power: 1.25,
    frost_tint: srgb8(200, 228, 255, 16),
};

const EVENING_WARM_AMBER: LightingPreset = LightingPreset {
    spot_color: srgb8(0xFF, 0x98, 0x38, 0xFF),
    core_intensity: 0.19,
    glow_intensity: 0.16,
    falloff_power: 1.25,
    frost_tint: srgb8(255, 214, 176, 15),
};

const NIGHT_MIDNIGHT_INDIGO: LightingPreset = LightingPreset {
    spot_color: srgb8(0x62, 0x78, 0xE8, 0xFF),
    core_intensity: 0.11,
    glow_intensity: 0.095,
    falloff_power: 1.35,
    frost_tint: srgb8(176, 188, 236, 11),
};

fn smoothstep01(u: f32) -> f32 {
    let t = u.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn blend_presets(a: LightingPreset, b: LightingPreset, u: f32) -> LightingPreset {
    if u <= 0.0 {
        return a;
    }
    if u >= 1.0 {
        return b;
    }
    let s = smoothstep01(u);
    LightingPreset {
        spot_color: a.spot_color.lerp(b.spot_color, s, ColorSpace::Oklab),
        core_intensity: a.core_intensity + (b.core_intensity - a.core_intensity) * s,
        glow_intensity: a.glow_intensity + (b.glow_intensity - a.glow_intensity) * s,
        falloff_power: a.falloff_power + (b.falloff_power - a.falloff_power) * s,
        frost_tint: a.frost_tint.lerp(b.frost_tint, s, ColorSpace::Oklab),
    }
}

fn preset_for_minute(minute_of_day: f32) -> LightingPreset {
    let m = minute_of_day.rem_euclid(MINUTES_PER_DAY);
    if m >= MINUTES_PER_DAY - HALF_WINDOW_MIN {
        let u = (m - (MINUTES_PER_DAY - HALF_WINDOW_MIN)) / TRANSITION_WINDOW_MIN;
        blend_presets(EVENING_WARM_AMBER, NIGHT_MIDNIGHT_INDIGO, u)
    } else if m < HALF_WINDOW_MIN {
        let u = (m + HALF_WINDOW_MIN) / TRANSITION_WINDOW_MIN;
        blend_presets(EVENING_WARM_AMBER, NIGHT_MIDNIGHT_INDIGO, u)
    } else if m < DAY_START_MIN - HALF_WINDOW_MIN {
        NIGHT_MIDNIGHT_INDIGO
    } else if m < DAY_START_MIN + HALF_WINDOW_MIN {
        let u = (m - (DAY_START_MIN - HALF_WINDOW_MIN)) / TRANSITION_WINDOW_MIN;
        blend_presets(NIGHT_MIDNIGHT_INDIGO, DAY_GLACIER_BLUE, u)
    } else if m < EVENING_START_MIN - HALF_WINDOW_MIN {
        DAY_GLACIER_BLUE
    } else if m < EVENING_START_MIN + HALF_WINDOW_MIN {
        let u = (m - (EVENING_START_MIN - HALF_WINDOW_MIN)) / TRANSITION_WINDOW_MIN;
        blend_presets(DAY_GLACIER_BLUE, EVENING_WARM_AMBER, u)
    } else {
        EVENING_WARM_AMBER
    }
}

pub fn evaluate_circadian_backdrop(now: Timestamp, tz: &TimeZone, base: Color) -> CanvasBackdrop {
    let zoned = now.to_zoned(tz.clone());
    let raw_secs = i64::from(zoned.hour().max(0)) * 3600
        + i64::from(zoned.minute().max(0)) * 60
        + i64::from(zoned.second().max(0));
    let quantized_secs = (raw_secs / BACKDROP_QUANTIZE_SECS) * BACKDROP_QUANTIZE_SECS;
    let preset = preset_for_minute(quantized_secs as f32 / 60.0);

    CanvasBackdrop {
        base,
        spotlight: AmbientSpotlight {
            origin_norm: Vec2::new(0.5, 0.0),
            spread_norm: Vec2::new(1.08, 0.96),
            color: preset.spot_color,
            core_intensity: preset.core_intensity,
            glow_intensity: preset.glow_intensity,
            falloff_power: preset.falloff_power,
        },
        frost: ProgressiveFrost {
            top_height: px(FROST_EDGE_HEIGHT_PX),
            bottom_height: px(FROST_EDGE_HEIGHT_PX),
            tint: preset.frost_tint,
            diffusion: 0.65,
            grain: 0.008,
        },
    }
}

pub struct CircadianBackdropController {
    clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    tz: TimeZone,
    last_bucket: Option<i64>,
    last_base: Option<Color>,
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
            last_base: None,
            cancel,
        }
    }

    pub fn sync(&mut self, window: &mut Window, base: Color) {
        let now = (self.clock)();
        let bucket = now.as_second().div_euclid(BACKDROP_QUANTIZE_SECS);
        if self.last_bucket == Some(bucket) && self.last_base == Some(base) {
            return;
        }
        self.last_bucket = Some(bucket);
        self.last_base = Some(base);
        window.set_canvas_backdrop(Some(evaluate_circadian_backdrop(now, &self.tz, base)));
    }
}

impl Drop for CircadianBackdropController {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
