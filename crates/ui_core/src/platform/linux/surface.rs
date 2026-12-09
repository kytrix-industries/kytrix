#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameGate {
    waiting_for_callback: bool,
    pending_redraw: bool,
    configured: bool,
}

impl FrameGate {
    pub fn on_configure(&mut self) {
        self.configured = true;
        self.waiting_for_callback = false;
        self.pending_redraw = true;
    }

    pub fn request_redraw(&mut self) {
        self.pending_redraw = true;
    }

    pub fn can_render(&self) -> bool {
        self.configured && self.pending_redraw && !self.waiting_for_callback
    }

    pub fn on_frame_submitted(&mut self, wait_callback: bool) {
        self.pending_redraw = false;
        self.waiting_for_callback = wait_callback;
    }

    pub fn on_frame_callback_done(&mut self) {
        self.waiting_for_callback = false;
    }
}

pub const fn fractional_scale_px(logical: u32, scale_120: u32) -> u32 {
    let s = if scale_120 == 0 { 120 } else { scale_120 };
    let px = ((logical as u64) * (s as u64) + 60) / 120;
    if px == 0 { 1 } else { px as u32 }
}

#[derive(Clone, Copy, Debug)]
pub struct WaylandSurfaceState {
    pub logical_width: u32,
    pub logical_height: u32,
    pub scale_120: u32,
    pub refresh_millihz: u32,
    pub frame_gate: FrameGate,
    pub pending_configure_serial: Option<u32>,
}

impl Default for WaylandSurfaceState {
    fn default() -> Self {
        Self {
            logical_width: 1280,
            logical_height: 800,
            scale_120: 120,
            refresh_millihz: 60_000,
            frame_gate: FrameGate::default(),
            pending_configure_serial: None,
        }
    }
}

impl WaylandSurfaceState {
    pub fn physical_size(&self) -> (u32, u32) {
        (
            fractional_scale_px(self.logical_width, self.scale_120),
            fractional_scale_px(self.logical_height, self.scale_120),
        )
    }

    pub fn refresh_hz(&self) -> f64 {
        if self.refresh_millihz >= 24_000 {
            self.refresh_millihz as f64 / 1000.0
        } else {
            60.0
        }
    }

    pub fn scale_factor(&self) -> f32 {
        (self.scale_120.max(60) as f32) / 120.0
    }
}
