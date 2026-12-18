#[cfg(feature = "audio")]
use std::{
    error::Error,
    num::NonZero,
    sync::{
        OnceLock,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use market_model::market::PositionSide;
#[cfg(feature = "audio")]
use rodio::{buffer::SamplesBuffer, stream::DeviceSinkBuilder};

use crate::engine::LiquidationTier;

pub const NORMAL_SOUND_THROTTLE: Duration = Duration::from_millis(600);
pub const WHALE_SOUND_THROTTLE: Duration = Duration::from_millis(300);

#[cfg(feature = "audio")]
const DEVICE_THREAD_NAME: &str = "force-order-audio";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AlertToneKind {
    ShortLiquidated,
    LongLiquidated,
    ShortWhale,
    LongWhale,
}

impl AlertToneKind {
    pub const fn from_order(side: PositionSide, tier: LiquidationTier) -> Self {
        let is_whale = matches!(tier, LiquidationTier::Whale);
        match (side, is_whale) {
            (PositionSide::Short, true) => Self::ShortWhale,
            (PositionSide::Short, false) => Self::ShortLiquidated,
            (PositionSide::Long, true) => Self::LongWhale,
            (PositionSide::Long, false) => Self::LongLiquidated,
        }
    }

    pub const fn is_whale(self) -> bool {
        matches!(self, Self::ShortWhale | Self::LongWhale)
    }

    pub const fn is_short_liq(self) -> bool {
        matches!(self, Self::ShortLiquidated | Self::ShortWhale)
    }
}

pub trait LiquidationsSoundPlayer: Send + Sync {
    fn play(&self, tone: AlertToneKind);
}

#[derive(Clone)]
pub struct LiquidationsSoundPlayerHandle(Arc<dyn LiquidationsSoundPlayer>);

impl LiquidationsSoundPlayerHandle {
    pub fn new<P: LiquidationsSoundPlayer + 'static>(player: P) -> Self {
        Self(Arc::new(player))
    }

    pub fn from_arc(player: Arc<dyn LiquidationsSoundPlayer>) -> Self {
        Self(player)
    }

    pub fn play(&self, tone: AlertToneKind) {
        self.0.play(tone);
    }
}

impl LiquidationsSoundPlayer for LiquidationsSoundPlayerHandle {
    fn play(&self, tone: AlertToneKind) {
        self.0.play(tone);
    }
}

pub struct DefaultLiquidationsSoundPlayer {
    #[cfg(feature = "audio")]
    requests: OnceLock<SyncSender<AlertToneKind>>,
}

impl Default for DefaultLiquidationsSoundPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl DefaultLiquidationsSoundPlayer {
    pub const fn new() -> Self {
        Self {
            #[cfg(feature = "audio")]
            requests: OnceLock::new(),
        }
    }
}

#[cfg(feature = "audio")]
impl LiquidationsSoundPlayer for DefaultLiquidationsSoundPlayer {
    fn play(&self, tone: AlertToneKind) {
        let sender = self.requests.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel(4);
            if let Err(error) = thread::Builder::new()
                .name(DEVICE_THREAD_NAME.to_owned())
                .spawn(move || serve_audio(rx))
            {
                log::warn!("liquidations audio thread could not spawn: {error}");
            }
            tx
        });
        let _ = sender.try_send(tone);
    }
}

#[cfg(not(feature = "audio"))]
impl LiquidationsSoundPlayer for DefaultLiquidationsSoundPlayer {
    fn play(&self, _tone: AlertToneKind) {}
}

#[cfg(feature = "audio")]
struct AudioDevice {
    sink: rodio::MixerDeviceSink,
    channels: rodio::ChannelCount,
    sample_rate: rodio::SampleRate,
    short_normal: Vec<f32>,
    long_normal: Vec<f32>,
    short_whale: Vec<f32>,
    long_whale: Vec<f32>,
}

#[cfg(feature = "audio")]
impl AudioDevice {
    fn play(&self, tone: AlertToneKind) {
        let samples = match tone {
            AlertToneKind::ShortLiquidated => &self.short_normal,
            AlertToneKind::LongLiquidated => &self.long_normal,
            AlertToneKind::ShortWhale => &self.short_whale,
            AlertToneKind::LongWhale => &self.long_whale,
        };
        self.sink.mixer().add(SamplesBuffer::new(
            self.channels,
            self.sample_rate,
            samples.clone(),
        ));
    }
}

#[cfg(feature = "audio")]
fn serve_audio(requests: Receiver<AlertToneKind>) {
    let device = match open_device() {
        Ok(device) => device,
        Err(error) => {
            log::warn!("liquidations audio unavailable: {error}");
            return;
        }
    };
    while let Ok(tone) = requests.recv() {
        device.play(tone);
    }
}

#[cfg(feature = "audio")]
fn open_device() -> Result<AudioDevice, Box<dyn Error>> {
    let mut sink = DeviceSinkBuilder::open_default_sink()?;
    sink.log_on_drop(false);
    let (channels, sample_rate, short_normal) =
        synthesize_tone_samples(AlertToneKind::ShortLiquidated);
    let (_, _, long_normal) = synthesize_tone_samples(AlertToneKind::LongLiquidated);
    let (_, _, short_whale) = synthesize_tone_samples(AlertToneKind::ShortWhale);
    let (_, _, long_whale) = synthesize_tone_samples(AlertToneKind::LongWhale);
    Ok(AudioDevice {
        sink,
        channels,
        sample_rate,
        short_normal,
        long_normal,
        short_whale,
        long_whale,
    })
}

#[cfg(feature = "audio")]
pub fn synthesize_tone_samples(
    tone: AlertToneKind,
) -> (rodio::ChannelCount, rodio::SampleRate, Vec<f32>) {
    const SAMPLE_RATE: u32 = 44_100;
    let (duration_ms, f1, f2, gain, harmonic) = match tone {
        AlertToneKind::ShortLiquidated => (145u32, 880.0_f32, 1_174.66_f32, 0.14_f32, 0.0_f32),
        AlertToneKind::LongLiquidated => (155u32, 523.25_f32, 392.00_f32, 0.15_f32, 0.0_f32),
        AlertToneKind::ShortWhale => (220u32, 880.0_f32, 1_318.51_f32, 0.19_f32, 0.35_f32),
        AlertToneKind::LongWhale => (230u32, 440.0_f32, 293.66_f32, 0.20_f32, 0.40_f32),
    };
    let frames = ((SAMPLE_RATE * duration_ms) / 1_000) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    let tau = std::f32::consts::TAU;
    for frame in 0..frames {
        let t = frame as f32 / SAMPLE_RATE as f32;
        let attack = (t / 0.004).min(1.0);
        let decay_a = (-t * 20.0).exp();
        let tone_a = (tau * f1 * t).sin() * decay_a;
        let tone_b = if t >= 0.050 {
            let tb = t - 0.050;
            let attack_b = (tb / 0.004).min(1.0);
            (tau * f2 * tb).sin() * (-tb * 18.0).exp() * attack_b * 0.85
        } else {
            0.0
        };
        let shimmer = if harmonic > 0.0 {
            (tau * (f2 * 1.5) * t).sin() * (-t * 14.0).exp() * harmonic
        } else {
            0.0
        };
        let sample = ((tone_a + tone_b + shimmer) * attack * gain).clamp(-1.0, 1.0);
        samples.push(sample);
        samples.push(sample);
    }
    let channels = NonZero::new(2u16).expect("non-zero stereo channel count");
    let rate = NonZero::new(SAMPLE_RATE).expect("non-zero sample rate");
    (channels, rate, samples)
}

#[derive(Clone, Copy, Debug, Default)]
struct SideThrottle {
    last_time: Option<Instant>,
    last_was_whale: bool,
}

impl SideThrottle {
    fn allows(&mut self, now: Instant, is_whale: bool) -> bool {
        match self.last_time {
            Some(prev) => {
                let elapsed = now.saturating_duration_since(prev);
                let allowed = if is_whale {
                    !self.last_was_whale || elapsed >= WHALE_SOUND_THROTTLE
                } else {
                    elapsed >= NORMAL_SOUND_THROTTLE
                };
                if allowed {
                    self.last_time = Some(now);
                    self.last_was_whale = is_whale;
                }
                allowed
            }
            None => {
                self.last_time = Some(now);
                self.last_was_whale = is_whale;
                true
            }
        }
    }

    fn reset(&mut self) {
        self.last_time = None;
        self.last_was_whale = false;
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CascadeSoundThrottle {
    short_side: SideThrottle,
    long_side: SideThrottle,
}

impl CascadeSoundThrottle {
    pub const fn new() -> Self {
        Self {
            short_side: SideThrottle {
                last_time: None,
                last_was_whale: false,
            },
            long_side: SideThrottle {
                last_time: None,
                last_was_whale: false,
            },
        }
    }

    pub fn allows(&mut self, now: Instant, tone: AlertToneKind) -> bool {
        if tone.is_short_liq() {
            self.short_side.allows(now, tone.is_whale())
        } else {
            self.long_side.allows(now, tone.is_whale())
        }
    }

    pub fn reset(&mut self) {
        self.short_side.reset();
        self.long_side.reset();
    }
}
