use std::{sync::Arc, time::Duration};

use jiff::{Timestamp, tz::TimeZone};
use tokio::{runtime::Handle, time::MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use ui::{
    app::Window,
    color::Color,
    math::{Vec2, px},
    runtime::types::Dispatcher,
    style::{AmbientSpotlight, CanvasBackdrop, ProgressiveFrost},
    theme::relative_luminance,
};

pub const FROST_EDGE_HEIGHT_PX: f32 = 160.0;
pub const BACKDROP_QUANTIZE_SECS: i64 = 15;

const TRANSITION_WINDOW_MIN: f32 = 30.0;
const HALF_WINDOW_MIN: f32 = 15.0;
const DAY_START_MIN: f32 = 9.0 * 60.0;
const EVENING_START_MIN: f32 = 18.0 * 60.0;
const MINUTES_PER_DAY: f32 = 24.0 * 60.0;

const SPOT_GAIN: f32 = 1.8;
const TOP_TINT_GAIN: f32 = 0.14;
const TOP_DIFFUSION: f32 = 0.70;
const TOP_RIM_BASE: f32 = 0.1;
const BOTTOM_RIM_BASE: f32 = 0.1;
const BOTTOM_BOUNCE_BASE: f32 = 0.08;
const BOTTOM_ARCH: f32 = 0.54;
const RIM_WIDTH_PX: f32 = 12.0;
const FROST_GRAIN: f32 = 0.01;

#[derive(Clone, Copy)]
struct LightingPreset {
    spot_color: Color,
    core_intensity: f32,
    glow_intensity: f32,
    falloff_power: f32,
    top_tint: Color,
    bottom_bounce_luma: f32,
    top_rim: f32,
    bottom_rim: f32,
}

const fn circadian_preset(
    spot_hex: u32,
    base_core: f32,
    base_glow: f32,
    falloff_power: f32,
    tint_rgb: [u8; 3],
    tint_alpha_u8: u8,
) -> LightingPreset {
    let energy = base_glow / 0.17;
    let night_scale = 0.78 + 0.22 * energy;
    LightingPreset {
        spot_color: Color::hex(spot_hex),
        core_intensity: base_core * SPOT_GAIN,
        glow_intensity: base_glow * SPOT_GAIN,
        falloff_power,
        top_tint: Color::rgb8(tint_rgb[0], tint_rgb[1], tint_rgb[2])
            .with_opacity((tint_alpha_u8 as f32 / 255.0) * TOP_TINT_GAIN),
        bottom_bounce_luma: BOTTOM_BOUNCE_BASE * night_scale,
        top_rim: TOP_RIM_BASE * (0.72 + 0.28 * energy),
        bottom_rim: BOTTOM_RIM_BASE * night_scale,
    }
}

const DAY_GLACIER_BLUE: LightingPreset =
    circadian_preset(0x4ABFFE, 0.21, 0.17, 1.25, [200, 228, 255], 16);

const EVENING_WARM_AMBER: LightingPreset =
    circadian_preset(0xFE983B, 0.19, 0.16, 1.25, [255, 214, 176], 15);

const NIGHT_MIDNIGHT_INDIGO: LightingPreset =
    circadian_preset(0x6278E7, 0.11, 0.095, 1.35, [176, 188, 236], 11);

fn smoothstep01(u: f32) -> f32 {
    let t = u.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp_f32(a: f32, b: f32, s: f32) -> f32 {
    a + (b - a) * s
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
        spot_color: a.spot_color.lerp(b.spot_color, s),
        core_intensity: lerp_f32(a.core_intensity, b.core_intensity, s),
        glow_intensity: lerp_f32(a.glow_intensity, b.glow_intensity, s),
        falloff_power: lerp_f32(a.falloff_power, b.falloff_power, s),
        top_tint: a.top_tint.lerp(b.top_tint, s),
        bottom_bounce_luma: lerp_f32(a.bottom_bounce_luma, b.bottom_bounce_luma, s),
        top_rim: lerp_f32(a.top_rim, b.top_rim, s),
        bottom_rim: lerp_f32(a.bottom_rim, b.bottom_rim, s),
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
    let spot_luma = relative_luminance(preset.spot_color).max(0.001);

    CanvasBackdrop {
        base,
        spotlight: AmbientSpotlight {
            origin_norm: Vec2::new(0.5, 0.0),
            spread_norm: Vec2::new(1.46, 0.84),
            color: preset.spot_color,
            core_intensity: preset.core_intensity,
            glow_intensity: preset.glow_intensity,
            falloff_power: preset.falloff_power,
        },
        frost: ProgressiveFrost {
            top_height: px(FROST_EDGE_HEIGHT_PX),
            bottom_height: px(FROST_EDGE_HEIGHT_PX),
            top_tint: preset.top_tint,
            top_diffusion: TOP_DIFFUSION,
            bottom_bounce: preset.spot_color,
            bottom_bounce_intensity: preset.bottom_bounce_luma / spot_luma,
            bottom_arch: BOTTOM_ARCH,
            top_rim: preset.top_rim,
            bottom_rim: preset.bottom_rim,
            rim_width: px(RIM_WIDTH_PX),
            grain: FROST_GRAIN,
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
        window.set_clear_color(base);
        window.set_canvas_backdrop(Some(evaluate_circadian_backdrop(now, &self.tz, base)));
    }
}

impl Drop for CircadianBackdropController {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
