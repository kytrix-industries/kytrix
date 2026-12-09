#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PacerStats {
    pub refresh_hz: f64,
    pub frame_budget_ms: f64,
    pub ema_frame_ms: f64,
    pub total_frames: u64,
    pub dropped_frames: u64,
    pub idle_ticks: u64,
}

#[derive(Clone, Debug)]
pub struct FramePacer {
    refresh_hz: f64,
    ema_frame_ms: f64,
    last_frame_s: Option<f64>,
    total_frames: u64,
    dropped_frames: u64,
    idle_ticks: u64,
    redraw_requested: bool,
}

impl Default for FramePacer {
    fn default() -> Self {
        Self::new(60.0)
    }
}

impl FramePacer {
    pub fn new(refresh_hz: f64) -> Self {
        let hz = if refresh_hz.is_finite() && refresh_hz >= 24.0 {
            refresh_hz
        } else {
            60.0
        };
        Self {
            refresh_hz: hz,
            ema_frame_ms: 0.0,
            last_frame_s: None,
            total_frames: 0,
            dropped_frames: 0,
            idle_ticks: 0,
            redraw_requested: true,
        }
    }

    pub fn set_refresh_hz(&mut self, hz: f64) {
        if hz.is_finite() && hz >= 24.0 {
            self.refresh_hz = hz;
        }
    }

    pub fn refresh_hz(&self) -> f64 {
        self.refresh_hz
    }

    pub fn frame_interval_s(&self) -> f64 {
        1.0 / self.refresh_hz
    }

    pub fn request_redraw(&mut self) {
        self.redraw_requested = true;
    }

    pub fn needs_redraw(&self, has_active_animation: bool) -> bool {
        self.redraw_requested || has_active_animation
    }

    pub fn next_deadline_s(&self, now_s: f64, has_active_animation: bool) -> Option<f64> {
        if !self.needs_redraw(has_active_animation) {
            return None;
        }
        if self.redraw_requested
            && self
                .last_frame_s
                .is_none_or(|last| now_s - last >= self.frame_interval_s())
        {
            return Some(now_s);
        }
        let base = self.last_frame_s.unwrap_or(now_s);
        Some((base + self.frame_interval_s()).max(now_s))
    }

    pub fn record_rendered(&mut self, now_s: f64, frame_duration_ms: f64) {
        let budget = 1000.0 / self.refresh_hz;
        if let Some(prev) = self.last_frame_s {
            let dt_ms = (now_s - prev) * 1000.0;
            if dt_ms > budget * 1.5 && dt_ms < 250.0 {
                self.dropped_frames += 1;
            }
        }
        self.last_frame_s = Some(now_s);
        self.total_frames += 1;
        if self.ema_frame_ms == 0.0 {
            self.ema_frame_ms = frame_duration_ms;
        } else {
            self.ema_frame_ms = self.ema_frame_ms * 0.85 + frame_duration_ms * 0.15;
        }
        self.redraw_requested = false;
    }

    pub fn record_idle(&mut self) {
        self.idle_ticks += 1;
    }

    pub fn stats(&self) -> PacerStats {
        PacerStats {
            refresh_hz: self.refresh_hz,
            frame_budget_ms: 1000.0 / self.refresh_hz,
            ema_frame_ms: self.ema_frame_ms,
            total_frames: self.total_frames,
            dropped_frames: self.dropped_frames,
            idle_ticks: self.idle_ticks,
        }
    }
}
