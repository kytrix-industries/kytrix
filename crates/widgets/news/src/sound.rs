#[cfg(feature = "audio")]
use std::{
    error::Error,
    io::Cursor,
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

#[cfg(feature = "audio")]
use bytes::Bytes;
#[cfg(feature = "audio")]
use rodio::{Decoder, Source, buffer::SamplesBuffer, stream::DeviceSinkBuilder};

pub const SOUND_THROTTLE_INTERVAL: Duration = Duration::from_secs(10);

#[cfg(feature = "audio")]
const DEVICE_THREAD_NAME: &str = "news-notification-sound";

pub trait NewsSoundPlayer: Send + Sync {
    fn play(&self);
}

#[derive(Clone)]
pub struct NewsSoundPlayerHandle(Arc<dyn NewsSoundPlayer>);

impl NewsSoundPlayerHandle {
    pub fn new<P: NewsSoundPlayer + 'static>(player: P) -> Self {
        Self(Arc::new(player))
    }

    pub fn from_arc(player: Arc<dyn NewsSoundPlayer>) -> Self {
        Self(player)
    }

    pub fn play(&self) {
        self.0.play();
    }
}

impl NewsSoundPlayer for NewsSoundPlayerHandle {
    fn play(&self) {
        self.0.play();
    }
}

#[cfg(feature = "audio")]
enum AudioClipSource {
    Synthesized,
    Wav(Bytes),
}

pub struct DefaultNewsSoundPlayer {
    #[cfg(feature = "audio")]
    source: AudioClipSource,
    #[cfg(feature = "audio")]
    requests: OnceLock<SyncSender<()>>,
}

impl Default for DefaultNewsSoundPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl DefaultNewsSoundPlayer {
    pub const fn new() -> Self {
        Self {
            #[cfg(feature = "audio")]
            source: AudioClipSource::Synthesized,
            #[cfg(feature = "audio")]
            requests: OnceLock::new(),
        }
    }

    #[cfg(feature = "audio")]
    pub const fn from_wav_bytes(clip: Bytes) -> Self {
        Self {
            source: AudioClipSource::Wav(clip),
            requests: OnceLock::new(),
        }
    }
}

#[cfg(feature = "audio")]
impl NewsSoundPlayer for DefaultNewsSoundPlayer {
    fn play(&self) {
        let sender = self.requests.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel(1);
            let payload = match &self.source {
                AudioClipSource::Synthesized => None,
                AudioClipSource::Wav(bytes) => Some(bytes.clone()),
            };
            if let Err(error) = thread::Builder::new()
                .name(DEVICE_THREAD_NAME.to_owned())
                .spawn(move || serve_audio(rx, payload))
            {
                log::warn!("news notification audio thread could not spawn: {error}");
            }
            tx
        });
        let _ = sender.try_send(());
    }
}

#[cfg(not(feature = "audio"))]
impl NewsSoundPlayer for DefaultNewsSoundPlayer {
    fn play(&self) {}
}

#[cfg(feature = "audio")]
struct AudioDevice {
    sink: rodio::MixerDeviceSink,
    channels: rodio::ChannelCount,
    sample_rate: rodio::SampleRate,
    samples: Vec<f32>,
}

#[cfg(feature = "audio")]
impl AudioDevice {
    fn play(&self) {
        self.sink.mixer().add(SamplesBuffer::new(
            self.channels,
            self.sample_rate,
            self.samples.clone(),
        ));
    }
}

#[cfg(feature = "audio")]
fn serve_audio(requests: Receiver<()>, wav_clip: Option<Bytes>) {
    let device = match open_device(wav_clip.as_deref()) {
        Ok(device) => device,
        Err(error) => {
            log::warn!("news notification audio unavailable: {error}");
            return;
        }
    };
    while requests.recv().is_ok() {
        device.play();
    }
}

#[cfg(feature = "audio")]
fn open_device(wav_clip: Option<&[u8]>) -> Result<AudioDevice, Box<dyn Error>> {
    let mut sink = DeviceSinkBuilder::open_default_sink()?;
    sink.log_on_drop(false);
    let (channels, sample_rate, samples) = match wav_clip {
        Some(clip) => decode_wav_samples(clip)?,
        None => synthesize_chime_samples(),
    };
    Ok(AudioDevice {
        sink,
        channels,
        sample_rate,
        samples,
    })
}

#[cfg(feature = "audio")]
pub fn decode_wav_samples(
    clip: &[u8],
) -> Result<(rodio::ChannelCount, rodio::SampleRate, Vec<f32>), Box<dyn Error>> {
    let decoder = Decoder::try_from(Cursor::new(clip.to_vec()))?;
    let channels = decoder.channels();
    let sample_rate = decoder.sample_rate();
    let samples = decoder.collect();
    Ok((channels, sample_rate, samples))
}

#[cfg(feature = "audio")]
pub fn synthesize_chime_samples() -> (rodio::ChannelCount, rodio::SampleRate, Vec<f32>) {
    const SAMPLE_RATE: u32 = 44_100;
    const DURATION_MS: u32 = 180;
    let frames = ((SAMPLE_RATE * DURATION_MS) / 1_000) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    let tau = std::f32::consts::TAU;
    for frame in 0..frames {
        let t = frame as f32 / SAMPLE_RATE as f32;
        let attack = (t / 0.004).min(1.0);
        let decay_a = (-t * 22.0).exp();
        let tone_a = (tau * 880.0 * t).sin() * decay_a;
        let tone_b = if t >= 0.055 {
            let tb = t - 0.055;
            let attack_b = (tb / 0.004).min(1.0);
            (tau * 1_318.51 * tb).sin() * (-tb * 20.0).exp() * attack_b * 0.8
        } else {
            0.0
        };
        let sample = ((tone_a + tone_b) * attack * 0.16).clamp(-1.0, 1.0);
        samples.push(sample);
        samples.push(sample);
    }
    let channels = NonZero::new(2u16).expect("non-zero stereo channel count");
    let rate = NonZero::new(SAMPLE_RATE).expect("non-zero sample rate");
    (channels, rate, samples)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SoundThrottle {
    last: Option<Instant>,
}

impl SoundThrottle {
    pub const fn new() -> Self {
        Self { last: None }
    }

    pub fn allows(&mut self, now: Instant) -> bool {
        match self.last {
            Some(last) if now.saturating_duration_since(last) < SOUND_THROTTLE_INTERVAL => false,
            _ => {
                self.last = Some(now);
                true
            }
        }
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}
