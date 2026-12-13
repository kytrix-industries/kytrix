use crate::store::CandlePoint;

const OMEGA: f64 = 40.0;
const SETTLE_NORM_RATIO: f64 = 0.004;
const MAX_TRACK_S: f64 = 0.24;
const GLOW_PULSE_DURATION_S: f64 = 0.32;
const CHANGE_EPS: f64 = 1e-12;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveBarVisual {
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub real_close: f64,
    pub glow_pulse: f32,
}

impl LiveBarVisual {
    pub const fn settled(point: CandlePoint) -> Self {
        Self {
            open: point.open,
            high: point.high,
            low: point.low,
            close: point.close,
            real_close: point.close,
            glow_pulse: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct MonotoneCritDamp {
    target: f64,
    start_s: f64,
    c1: f64,
    c2: f64,
    init_dist: f64,
    settled: bool,
}

impl MonotoneCritDamp {
    fn snap(&mut self, value: f64, now_s: f64) {
        self.target = clean_f64(value);
        self.start_s = clean_time(now_s);
        self.c1 = 0.0;
        self.c2 = 0.0;
        self.init_dist = 0.0;
        self.settled = true;
    }

    fn eval_pos_vel(&self, now_s: f64) -> (f64, f64, bool) {
        if self.settled || self.init_dist <= 0.0 {
            return (self.target, 0.0, true);
        }
        let t = (clean_time(now_s) - self.start_s).max(0.0);
        if t >= MAX_TRACK_S {
            return (self.target, 0.0, true);
        }
        let env = (-OMEGA * t).exp();
        let linear = self.c1 + self.c2 * t;
        let d = env * linear;
        if d.abs() <= self.init_dist * SETTLE_NORM_RATIO {
            return (self.target, 0.0, true);
        }
        let vel = env * (self.c2 - OMEGA * linear);
        (self.target + d, vel, false)
    }

    fn retarget(&mut self, new_target: f64, now_s: f64) -> bool {
        let nt = clean_f64(new_target);
        let t_now = clean_time(now_s);
        let scale = nt.abs().max(self.target.abs()).max(1.0);
        if (nt - self.target).abs() <= CHANGE_EPS * scale {
            return false;
        }
        let (cur_pos, cur_vel, _) = self.eval_pos_vel(t_now);
        let d0 = cur_pos - nt;
        if d0.abs() <= CHANGE_EPS * scale {
            self.snap(nt, t_now);
            return true;
        }
        let v0 = if d0 > 0.0 {
            cur_vel.clamp(-OMEGA * d0, 0.0)
        } else {
            cur_vel.clamp(0.0, -OMEGA * d0)
        };
        self.target = nt;
        self.start_s = t_now;
        self.c1 = d0;
        self.c2 = v0 + OMEGA * d0;
        self.init_dist = d0.abs();
        self.settled = false;
        true
    }

    fn start_from(&mut self, from: f64, to: f64, now_s: f64) {
        self.snap(from, now_s);
        self.retarget(to, now_s);
    }

    fn sample_and_update(&mut self, now_s: f64) -> f64 {
        let (pos, _, done) = self.eval_pos_vel(now_s);
        if done {
            self.settled = true;
            self.c1 = 0.0;
            self.c2 = 0.0;
            self.init_dist = 0.0;
            self.target
        } else {
            pos
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LiveBarAnimator {
    active_ts: Option<i64>,
    open: f64,
    close: MonotoneCritDamp,
    high: MonotoneCritDamp,
    low: MonotoneCritDamp,
    pulse_start_s: Option<f64>,
}

impl LiveBarAnimator {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn snap(&mut self, point: CandlePoint, now_s: f64) {
        self.active_ts = Some(point.timestamp);
        self.open = clean_f64(point.open);
        self.close.snap(point.close, now_s);
        self.high.snap(point.high, now_s);
        self.low.snap(point.low, now_s);
        self.pulse_start_s = None;
    }

    pub fn start_new_bar(&mut self, point: CandlePoint, now_s: f64, reduce_motion: bool) {
        if reduce_motion {
            self.snap(point, now_s);
            return;
        }
        let t_now = clean_time(now_s);
        self.active_ts = Some(point.timestamp);
        self.open = clean_f64(point.open);
        self.close.start_from(self.open, point.close, t_now);
        self.high.start_from(self.open, point.high, t_now);
        self.low.start_from(self.open, point.low, t_now);
        self.pulse_start_s = Some(t_now);
    }

    pub fn retarget(&mut self, point: CandlePoint, now_s: f64, reduce_motion: bool) -> bool {
        if reduce_motion || self.active_ts != Some(point.timestamp) {
            self.snap(point, now_s);
            return false;
        }
        let t_now = clean_time(now_s);
        self.open = clean_f64(point.open);
        let c_changed = self.close.retarget(point.close, t_now);
        let h_changed = self.high.retarget(point.high, t_now);
        let l_changed = self.low.retarget(point.low, t_now);
        let any_changed = c_changed || h_changed || l_changed;
        if any_changed {
            self.pulse_start_s = Some(t_now);
        }
        any_changed
    }

    pub fn is_active(&self) -> bool {
        self.active_ts.is_some()
            && (!self.close.settled
                || !self.high.settled
                || !self.low.settled
                || self.pulse_start_s.is_some())
    }

    pub fn sample(&mut self, point: CandlePoint, now_s: f64, reduce_motion: bool) -> LiveBarVisual {
        if reduce_motion || self.active_ts != Some(point.timestamp) {
            self.snap(point, now_s);
            return LiveBarVisual::settled(point);
        }
        let t_now = clean_time(now_s);
        self.open = clean_f64(point.open);
        let close = self.close.sample_and_update(t_now);
        let high = self.high.sample_and_update(t_now).max(self.open).max(close);
        let low = self.low.sample_and_update(t_now).min(self.open).min(close);
        let glow_pulse = match self.pulse_start_s {
            Some(ps) => {
                let u = ((t_now - ps) / GLOW_PULSE_DURATION_S).max(0.0);
                if u >= 1.0 {
                    self.pulse_start_s = None;
                    0.0
                } else {
                    let rem = (1.0 - u) as f32;
                    rem * rem * rem
                }
            }
            None => 0.0,
        };
        LiveBarVisual {
            open: self.open,
            high,
            low,
            close,
            real_close: point.close,
            glow_pulse,
        }
    }
}

#[inline]
fn clean_f64(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

#[inline]
fn clean_time(v: f64) -> f64 {
    if v.is_finite() && v >= 0.0 { v } else { 0.0 }
}
