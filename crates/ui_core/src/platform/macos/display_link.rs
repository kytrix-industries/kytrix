#[derive(Clone, Copy, Debug)]
pub struct DisplayLinkPacer {
    preferred_hz: f64,
    active: bool,
    last_target_timestamp_s: f64,
    presented_frames: u64,
}

impl Default for DisplayLinkPacer {
    fn default() -> Self {
        Self::new(120.0)
    }
}

impl DisplayLinkPacer {
    pub fn new(preferred_hz: f64) -> Self {
        Self {
            preferred_hz: preferred_hz.clamp(24.0, 240.0),
            active: false,
            last_target_timestamp_s: 0.0,
            presented_frames: 0,
        }
    }

    pub fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn set_preferred_hz(&mut self, hz: f64) {
        if hz.is_finite() && hz >= 24.0 {
            self.preferred_hz = hz.clamp(24.0, 240.0);
        }
    }

    pub fn preferred_hz(&self) -> f64 {
        self.preferred_hz
    }

    pub fn on_vsync_callback(&mut self, target_timestamp_s: f64) -> f64 {
        let dt = if self.last_target_timestamp_s > 0.0
            && target_timestamp_s > self.last_target_timestamp_s
        {
            target_timestamp_s - self.last_target_timestamp_s
        } else {
            1.0 / self.preferred_hz
        };
        self.last_target_timestamp_s = target_timestamp_s;
        dt
    }

    pub fn on_presented(&mut self) {
        self.presented_frames += 1;
    }

    pub fn presented_frames(&self) -> u64 {
        self.presented_frames
    }
}
