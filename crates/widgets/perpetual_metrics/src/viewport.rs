pub const DEFAULT_VISIBLE_BARS: f64 = 60.0;
pub const MIN_VISIBLE_BARS: f64 = 10.0;
pub const DEFAULT_RIGHT_PAD_BARS: f64 = 0.5;
const FOLLOW_LATEST_SNAP_EPS: f64 = 0.05;
const VISIBLE_EDGE_EPS: f64 = 1e-6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VisibleRange {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StatsXProjection {
    pub origin_x: f64,
    pub step_px: f64,
    pub inv_step_px: f64,
    pub plot_left: f64,
    pub plot_width: f64,
}

impl StatsXProjection {
    #[inline]
    pub fn index_to_x(&self, idx: usize) -> f32 {
        (idx as f64).mul_add(self.step_px, self.origin_x) as f32
    }

    #[inline]
    pub fn x_to_slot_f64(&self, local_x: f32) -> f64 {
        (f64::from(local_x) - self.origin_x) * self.inv_step_px
    }

    #[inline]
    pub fn x_to_index(&self, local_x: f32, len: usize) -> Option<usize> {
        if len == 0
            || !local_x.is_finite()
            || !self.plot_width.is_finite()
            || self.plot_width <= 0.0
        {
            return None;
        }
        let lx = f64::from(local_x);
        if lx < self.plot_left || lx > self.plot_left + self.plot_width {
            return None;
        }
        let slot = self.x_to_slot_f64(local_x).round();
        if !slot.is_finite() {
            return None;
        }
        Some((slot as isize).clamp(0, (len - 1) as isize) as usize)
    }

    pub fn visible_range(&self, len: usize) -> VisibleRange {
        if len == 0 || !self.plot_width.is_finite() || self.plot_width <= 0.0 {
            return VisibleRange { start: 0, end: 0 };
        }
        let left_slot = (self.plot_left - self.origin_x) * self.inv_step_px;
        let right_slot = (self.plot_left + self.plot_width - self.origin_x) * self.inv_step_px;
        let raw_start = (left_slot - 0.5 + VISIBLE_EDGE_EPS).floor() as isize + 1;
        let raw_end = (right_slot + 0.5 - VISIBLE_EDGE_EPS).ceil() as isize;
        let max_idx = (len - 1) as isize;
        let start = raw_start.clamp(0, max_idx) as usize;
        let end = raw_end.clamp((start + 1) as isize, len as isize) as usize;
        VisibleRange { start, end }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StatsViewport {
    pub visible_bars: f64,
    pub right_offset: f64,
    pub custom_zoom: bool,
}

impl Default for StatsViewport {
    fn default() -> Self {
        Self {
            visible_bars: DEFAULT_VISIBLE_BARS,
            right_offset: 0.0,
            custom_zoom: false,
        }
    }
}

impl StatsViewport {
    pub fn is_following_latest(&self) -> bool {
        self.right_offset <= FOLLOW_LATEST_SNAP_EPS
    }

    pub fn clamp(&mut self, len: usize) {
        if len == 0 {
            self.right_offset = 0.0;
            return;
        }
        if !self.visible_bars.is_finite() {
            self.visible_bars = DEFAULT_VISIBLE_BARS;
        }
        let max_vis = (len as f64).max(DEFAULT_VISIBLE_BARS);
        self.visible_bars = self.visible_bars.clamp(MIN_VISIBLE_BARS, max_vis);
        self.right_offset = Self::clamp_right_offset(self.right_offset, len);
    }

    pub fn x_projection(&self, len: usize, plot_left: f32, plot_width: f32) -> StatsXProjection {
        let eff_visible = self.effective_visible_bars(len);
        let plot_left_f = f64::from(plot_left);
        let plot_width_f = f64::from(plot_width.max(1.0));
        let step_px = (plot_width_f / (eff_visible + DEFAULT_RIGHT_PAD_BARS)).max(0.5);
        let inv_step_px = 1.0 / step_px;
        let right_edge_idx = (len.saturating_sub(1) as f64) - self.right_offset;
        let right_anchor_x =
            (plot_left_f + plot_width_f) - (0.5 + DEFAULT_RIGHT_PAD_BARS) * step_px;
        let origin_x = right_anchor_x - right_edge_idx * step_px;
        StatsXProjection {
            origin_x,
            step_px,
            inv_step_px,
            plot_left: plot_left_f,
            plot_width: plot_width_f,
        }
    }

    pub fn zoom_at(
        &mut self,
        local_x: f32,
        plot_left: f32,
        plot_width: f32,
        len: usize,
        zoom_factor: f64,
    ) -> bool {
        if len == 0
            || plot_width <= 1.0
            || !plot_width.is_finite()
            || !local_x.is_finite()
            || !zoom_factor.is_finite()
            || zoom_factor <= 0.0
        {
            return false;
        }
        let old_proj = self.x_projection(len, plot_left, plot_width);
        let anchor_slot = old_proj.x_to_slot_f64(local_x);
        let old_eff = self.effective_visible_bars(len);
        let max_vis = (len as f64).max(MIN_VISIBLE_BARS);
        let next_visible = (old_eff * zoom_factor).clamp(MIN_VISIBLE_BARS, max_vis);

        let plot_width_f = f64::from(plot_width);
        let new_step = (plot_width_f / (next_visible + DEFAULT_RIGHT_PAD_BARS)).max(0.5);
        let new_right_anchor_x =
            f64::from(plot_left + plot_width) - (0.5 + DEFAULT_RIGHT_PAD_BARS) * new_step;
        let raw_right_offset = (len.saturating_sub(1) as f64)
            - anchor_slot
            - (new_right_anchor_x - f64::from(local_x)) / new_step;
        let next_right_offset = Self::clamp_right_offset(raw_right_offset, len);

        let changed = (next_visible - self.visible_bars).abs() > 1e-6
            || (next_visible - old_eff).abs() > 1e-6
            || (next_right_offset - self.right_offset).abs() > 1e-6;
        if !changed {
            return false;
        }
        self.visible_bars = next_visible;
        self.right_offset = next_right_offset;
        self.custom_zoom = true;
        true
    }

    pub fn pan_by_px(
        &mut self,
        start_right_offset: f64,
        dx_px: f32,
        plot_width: f32,
        len: usize,
    ) -> bool {
        if len == 0
            || plot_width <= 1.0
            || !plot_width.is_finite()
            || !dx_px.is_finite()
            || !start_right_offset.is_finite()
        {
            return false;
        }
        let proj = self.x_projection(len, 0.0, plot_width);
        let raw = start_right_offset + f64::from(dx_px) * proj.inv_step_px;
        let next = Self::clamp_right_offset(raw, len);
        if (next - self.right_offset).abs() > 1e-6 {
            self.right_offset = next;
            true
        } else {
            false
        }
    }

    pub fn zoom_from_xaxis_drag(
        &mut self,
        start_visible_bars: f64,
        start_x: f32,
        cur_x: f32,
        plot_width: f32,
        len: usize,
    ) -> bool {
        if len == 0
            || plot_width <= 1.0
            || !plot_width.is_finite()
            || !start_visible_bars.is_finite()
            || !start_x.is_finite()
            || !cur_x.is_finite()
        {
            return false;
        }
        let dx = f64::from(cur_x - start_x);
        let norm = dx / f64::from(plot_width.max(40.0));
        let factor = (norm * 2.5).exp();
        let max_vis = (len as f64).max(MIN_VISIBLE_BARS);
        let next_vis = (start_visible_bars * factor).clamp(MIN_VISIBLE_BARS, max_vis);
        let prev_vis = self.visible_bars;
        let prev_right = self.right_offset;
        if (next_vis - prev_vis).abs() <= 1e-6 {
            return false;
        }
        self.visible_bars = next_vis;
        self.custom_zoom = true;
        self.clamp(len);
        (self.visible_bars - prev_vis).abs() > 1e-6 || (self.right_offset - prev_right).abs() > 1e-6
    }

    pub fn reset(&mut self) {
        self.visible_bars = DEFAULT_VISIBLE_BARS;
        self.right_offset = 0.0;
        self.custom_zoom = false;
    }

    pub fn jump_to_latest(&mut self) {
        self.right_offset = 0.0;
    }

    pub fn reconcile_after_snapshot(&mut self, old_timestamps: &[i64], new_timestamps: &[i64]) {
        if self.is_following_latest() || old_timestamps.is_empty() || new_timestamps.is_empty() {
            self.right_offset = 0.0;
            self.clamp(new_timestamps.len());
            return;
        }
        let old_last = (old_timestamps.len() - 1) as f64;
        let old_anchor_idx = (old_last - self.right_offset).round().clamp(0.0, old_last) as usize;
        let target_ts = old_timestamps[old_anchor_idx];
        let pos = new_timestamps.partition_point(|&t| t < target_ts);
        let new_anchor_idx = if pos == 0 {
            0
        } else if pos >= new_timestamps.len() {
            new_timestamps.len() - 1
        } else {
            let prev = new_timestamps[pos - 1];
            let next = new_timestamps[pos];
            if target_ts.saturating_sub(prev) <= next.saturating_sub(target_ts) {
                pos - 1
            } else {
                pos
            }
        };
        self.right_offset = (new_timestamps.len() - 1) as f64 - new_anchor_idx as f64;
        self.clamp(new_timestamps.len());
    }

    fn effective_visible_bars(&self, len: usize) -> f64 {
        if len == 0 {
            1.0
        } else if !self.custom_zoom && len < DEFAULT_VISIBLE_BARS as usize {
            len as f64
        } else {
            self.visible_bars
                .clamp(MIN_VISIBLE_BARS, (len as f64).max(MIN_VISIBLE_BARS))
        }
    }

    fn clamp_right_offset(raw: f64, len: usize) -> f64 {
        if len == 0 || !raw.is_finite() {
            return 0.0;
        }
        let eff_min = MIN_VISIBLE_BARS.min(len as f64);
        let max_right = (len as f64 - eff_min).max(0.0);
        let clamped = raw.clamp(0.0, max_right);
        if clamped <= FOLLOW_LATEST_SNAP_EPS {
            0.0
        } else {
            clamped
        }
    }
}
