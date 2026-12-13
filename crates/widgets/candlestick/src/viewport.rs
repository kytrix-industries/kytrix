use smol_str::{SmolStr, format_smolstr};
use ui::{
    finance::plot_frame::compute_nice_scale,
    kit::format::{format_compact_volume, format_percent, format_price},
};

use crate::{
    config::{
        MAX_PANES, MAX_SPLITTERS, PANE_WEIGHT_MAX, PANE_WEIGHT_MIN, PaneId, PaneWeights,
        PriceScaleMode,
    },
    simd_kernels::{self, LodAggregate},
    store::{CandleStore, DEFAULT_STEP_PX, MAX_STEP_PX, MIN_STEP_PX},
};

pub const DEFAULT_RIGHT_OFFSET: f64 = 5.0;
pub const MIN_VISIBLE_BARS: f64 = 2.0;
pub const PANE_GAP_PX: f32 = 1.0;
pub const MIN_MAIN_PANE_HEIGHT: f32 = 80.0;
pub const MIN_SUB_PANE_HEIGHT: f32 = 44.0;
pub const SUB_LEGEND_TOP_PAD: f32 = 20.0;
pub const MAIN_LEGEND_TOP_PAD: f32 = 40.0;
pub const LOD_THRESHOLD_STEP_PX: f32 = 2.0;
const VISIBLE_EDGE_EPS: f64 = 1e-6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirtyPanes(u8);

impl DirtyPanes {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self((1u8 << MAX_PANES) - 1);
    pub const SUBPLOTS: Self = Self(((1u8 << MAX_PANES) - 1) & !PaneId::Main.bit());
    pub const OSCILLATORS: Self = Self(PaneId::Macd.bit() | PaneId::Rsi.bit() | PaneId::Kdj.bit());

    pub const fn single(pane: PaneId) -> Self {
        Self(pane.bit())
    }

    pub const fn pair(a: PaneId, b: PaneId) -> Self {
        Self(a.bit() | b.bit())
    }

    pub fn insert(&mut self, pane: PaneId) {
        self.0 |= pane.bit();
    }

    pub fn merge(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, pane: PaneId) -> bool {
        (self.0 & pane.bit()) != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn count(self) -> u32 {
        self.0.count_ones()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaneYManual([Option<(f64, f64)>; MAX_PANES]);

impl PaneYManual {
    pub const fn get(self, pane: PaneId) -> Option<(f64, f64)> {
        self.0[pane.index()]
    }

    pub fn set(&mut self, pane: PaneId, range: Option<(f64, f64)>) {
        self.0[pane.index()] = range;
    }

    pub const fn is_manual(self, pane: PaneId) -> bool {
        self.0[pane.index()].is_some()
    }

    pub fn any_manual(self) -> bool {
        self.0.iter().any(Option::is_some)
    }

    pub fn clear_all(&mut self) -> bool {
        let had = self.any_manual();
        self.0 = [None; MAX_PANES];
        had
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct XProjection {
    pub origin_x: f64,
    pub step_px: f64,
    pub inv_step_px: f64,
}

impl XProjection {
    #[inline]
    pub fn new(len: usize, plot_w: f32, step_px: f32, right_offset: f64) -> Self {
        let step = f64::from(step_px.max(MIN_STEP_PX));
        let origin_x = if len == 0 {
            0.0
        } else {
            f64::from(plot_w) - ((len as f64 - 1.0) + right_offset + 0.5) * step
        };
        Self {
            origin_x,
            step_px: step,
            inv_step_px: 1.0 / step,
        }
    }

    #[inline]
    pub fn slot_to_x_f64(self, slot: i64) -> f64 {
        (slot as f64).mul_add(self.step_px, self.origin_x)
    }

    #[inline]
    pub fn slot_to_x(self, slot: i64) -> f32 {
        self.slot_to_x_f64(slot) as f32
    }

    #[inline]
    pub fn index_to_x(self, index: usize) -> f32 {
        (index as f64).mul_add(self.step_px, self.origin_x) as f32
    }

    #[inline]
    pub fn x_to_slot_f64(self, x: f32) -> f64 {
        (f64::from(x) - self.origin_x) * self.inv_step_px
    }

    #[inline]
    pub fn x_to_slot(self, x: f32) -> i64 {
        self.x_to_slot_f64(x).round() as i64
    }

    #[inline]
    pub fn x_to_index(self, x: f32, len: usize) -> Option<usize> {
        if len == 0 {
            return None;
        }
        let slot = self.x_to_slot(x);
        if slot < 0 || (slot as usize) >= len {
            None
        } else {
            Some(slot as usize)
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VisibleRange {
    pub data_start: usize,
    pub data_end: usize,
    pub render_start: usize,
    pub render_end: usize,
    pub slot_start: i64,
    pub slot_end: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartViewport {
    pub step_px: f32,
    pub right_offset: f64,
    pub x_custom_zoom: bool,
    pub y_manual: PaneYManual,
}

impl Default for ChartViewport {
    fn default() -> Self {
        Self {
            step_px: DEFAULT_STEP_PX,
            right_offset: DEFAULT_RIGHT_OFFSET,
            x_custom_zoom: false,
            y_manual: PaneYManual::default(),
        }
    }
}

impl ChartViewport {
    pub fn reset_x(&mut self, len: usize, plot_w: f32) {
        self.step_px = DEFAULT_STEP_PX;
        self.right_offset = DEFAULT_RIGHT_OFFSET;
        self.x_custom_zoom = false;
        self.clamp(len, plot_w);
    }

    pub fn y_manual_for(&self, pane: PaneId) -> Option<(f64, f64)> {
        self.y_manual.get(pane)
    }

    pub fn has_manual_y(&self, pane: PaneId) -> bool {
        self.y_manual.is_manual(pane)
    }

    pub fn reset_pane_y(&mut self, pane: PaneId) -> bool {
        if self.y_manual.is_manual(pane) {
            self.y_manual.set(pane, None);
            true
        } else {
            false
        }
    }

    pub fn reset_all_y(&mut self) -> bool {
        self.y_manual.clear_all()
    }

    pub fn has_custom_x(&self) -> bool {
        self.x_custom_zoom
    }

    pub fn is_following_latest(&self) -> bool {
        self.right_offset >= 0.0
    }

    pub fn is_index_in_viewport(&self, index: usize, len: usize, plot_w: f32) -> bool {
        if len == 0 || index >= len || plot_w <= 1.0 {
            return false;
        }
        let proj = self.x_projection(len, plot_w);
        let x = proj.slot_to_x_f64(index as i64);
        let half_w = f64::from(self.body_width()) * 0.5;
        x + half_w > 0.0 && x - half_w < f64::from(plot_w)
    }

    pub fn body_width(&self) -> f32 {
        let max_w = (self.step_px - 0.5).max(1.0);
        (self.step_px * 0.70).clamp(1.0, max_w)
    }

    pub fn visible_capacity(&self, plot_w: f32) -> f64 {
        (f64::from(plot_w) / f64::from(self.step_px.max(MIN_STEP_PX))).max(0.0)
    }

    pub fn min_right_offset(&self, len: usize, plot_w: f32) -> f64 {
        Self::min_right_offset_for_step(self.step_px, len, plot_w)
    }

    pub fn max_right_offset(&self, len: usize, plot_w: f32) -> f64 {
        Self::max_right_offset_for_step(self.step_px, len, plot_w)
    }

    pub fn clamp(&mut self, len: usize, plot_w: f32) {
        self.step_px = self.step_px.clamp(MIN_STEP_PX, MAX_STEP_PX);
        if len == 0 || plot_w <= 1.0 {
            return;
        }
        self.right_offset =
            Self::clamp_right_offset_for_step(self.right_offset, self.step_px, len, plot_w);
    }

    pub fn on_resize(&mut self, len: usize, plot_w: f32) {
        self.clamp(len, plot_w);
    }

    pub fn on_new_bar_appended(&mut self, new_len: usize, plot_w: f32) {
        if self.right_offset < 0.0 {
            self.right_offset -= 1.0;
        }
        self.clamp(new_len, plot_w);
    }

    #[inline]
    pub fn x_projection(&self, len: usize, plot_w: f32) -> XProjection {
        XProjection::new(len, plot_w, self.step_px, self.right_offset)
    }

    pub fn visible_range(&self, len: usize, plot_w: f32) -> VisibleRange {
        if len == 0 || plot_w <= 1.0 {
            return VisibleRange::default();
        }
        let proj = self.x_projection(len, plot_w);
        let left_f = (0.0 - proj.origin_x) * proj.inv_step_px - 0.5 + VISIBLE_EDGE_EPS;
        let right_f =
            (f64::from(plot_w) - proj.origin_x) * proj.inv_step_px + 0.5 - VISIBLE_EDGE_EPS;
        let slot_start = left_f.floor() as i64 + 1;
        let slot_end = (right_f.ceil() as i64).max(slot_start + 1);

        let len_i64 = len as i64;
        let (data_start, data_end) = if slot_end <= 0 {
            (0, 1)
        } else if slot_start >= len_i64 {
            (len - 1, len)
        } else {
            let s = slot_start.clamp(0, len_i64 - 1) as usize;
            let e = (slot_end.clamp(1, len_i64) as usize).max(s + 1).min(len);
            (s, e)
        };

        let render_start = data_start.saturating_sub(1);
        let render_end = (data_end + 1).min(len);

        VisibleRange {
            data_start,
            data_end,
            render_start,
            render_end,
            slot_start,
            slot_end,
        }
    }

    #[inline]
    pub fn slot_to_x(&self, slot: i64, len: usize, plot_w: f32) -> f32 {
        if len == 0 {
            return 0.0;
        }
        self.x_projection(len, plot_w).slot_to_x(slot)
    }

    #[inline]
    pub fn index_to_x(&self, index: usize, len: usize, plot_w: f32) -> f32 {
        if len == 0 {
            return 0.0;
        }
        self.x_projection(len, plot_w).index_to_x(index)
    }

    #[inline]
    pub fn x_to_slot(&self, x: f32, len: usize, plot_w: f32) -> Option<i64> {
        if len == 0 {
            return None;
        }
        Some(self.x_projection(len, plot_w).x_to_slot(x))
    }

    #[inline]
    pub fn x_to_index(&self, x: f32, len: usize, plot_w: f32) -> Option<usize> {
        self.x_projection(len, plot_w).x_to_index(x, len)
    }

    pub fn pan_from(&mut self, start_right_offset: f64, dx: f32, len: usize, plot_w: f32) -> bool {
        if len == 0 || plot_w <= 1.0 || !dx.is_finite() {
            return false;
        }
        let raw = start_right_offset - f64::from(dx) / f64::from(self.step_px.max(MIN_STEP_PX));
        let next = Self::clamp_right_offset_for_step(raw, self.step_px, len, plot_w);
        if (next - self.right_offset).abs() > 1e-6 {
            self.right_offset = next;
            true
        } else {
            false
        }
    }

    pub fn zoom_at(&mut self, delta: f32, anchor_x: f32, len: usize, plot_w: f32) -> bool {
        if len == 0 || plot_w <= 1.0 || !delta.is_finite() || delta.abs() < 1e-4 {
            return false;
        }
        let factor = if delta > 0.0 { 1.12 } else { 1.0 / 1.12 };
        self.apply_zoom_factor(factor, anchor_x, len, plot_w)
    }

    pub fn zoom_from_axis_drag(
        &mut self,
        start_step: f32,
        start_right_offset: f64,
        start_local_x: f32,
        curr_local_x: f32,
        len: usize,
        plot_w: f32,
    ) -> bool {
        if len == 0 || plot_w <= 1.0 || !start_local_x.is_finite() || !curr_local_x.is_finite() {
            return false;
        }
        let min_dist = (plot_w * 0.05).max(24.0).min(plot_w.max(1.0));
        let start_dist = (plot_w - start_local_x).clamp(min_dist, plot_w.max(min_dist));
        let curr_dist = (plot_w - curr_local_x).max(1.0);
        let factor =
            (curr_dist / start_dist).clamp(MIN_STEP_PX / MAX_STEP_PX, MAX_STEP_PX / MIN_STEP_PX);
        let next_step = (start_step * factor).clamp(MIN_STEP_PX, MAX_STEP_PX);
        let next_right_offset =
            Self::clamp_right_offset_for_step(start_right_offset, next_step, len, plot_w);
        if (next_step - self.step_px).abs() < 1e-4
            && (next_right_offset - self.right_offset).abs() < 1e-6
        {
            return false;
        }
        self.step_px = next_step;
        self.right_offset = next_right_offset;
        self.x_custom_zoom = true;
        true
    }

    fn apply_zoom_factor(&mut self, factor: f32, anchor_x: f32, len: usize, plot_w: f32) -> bool {
        let old_step = self.step_px;
        let next_step = (old_step * factor).clamp(MIN_STEP_PX, MAX_STEP_PX);
        if (next_step - old_step).abs() < 1e-4 {
            return false;
        }
        let old_proj = self.x_projection(len, plot_w);
        let anchor_slot = old_proj.x_to_slot_f64(anchor_x);
        let new_dist = (f64::from(plot_w) - f64::from(anchor_x)) / f64::from(next_step) - 0.5;
        let raw_right_offset = anchor_slot - (len as f64 - 1.0) + new_dist;
        let next_right_offset =
            Self::clamp_right_offset_for_step(raw_right_offset, next_step, len, plot_w);
        self.step_px = next_step;
        self.right_offset = next_right_offset;
        self.x_custom_zoom = true;
        true
    }

    #[inline]
    fn min_visible_bars_for_step(step: f32, len: usize, plot_w: f32) -> f64 {
        if len == 0 || plot_w <= 0.0 {
            return 0.0;
        }
        let cap = f64::from(plot_w) / f64::from(step.max(MIN_STEP_PX));
        MIN_VISIBLE_BARS.min(len as f64).min(cap)
    }

    #[inline]
    fn min_right_offset_for_step(step: f32, len: usize, plot_w: f32) -> f64 {
        if len == 0 {
            return 0.0;
        }
        Self::min_visible_bars_for_step(step, len, plot_w) - (len as f64)
    }

    #[inline]
    fn max_right_offset_for_step(step: f32, len: usize, plot_w: f32) -> f64 {
        if len == 0 || plot_w <= 0.0 {
            return 0.0;
        }
        let cap = f64::from(plot_w) / f64::from(step.max(MIN_STEP_PX));
        (cap - Self::min_visible_bars_for_step(step, len, plot_w)).max(0.0)
    }

    #[inline]
    fn clamp_right_offset_for_step(raw: f64, step: f32, len: usize, plot_w: f32) -> f64 {
        let lo = Self::min_right_offset_for_step(step, len, plot_w);
        let hi = Self::max_right_offset_for_step(step, len, plot_w).max(lo);
        raw.clamp(lo, hi)
    }

    pub fn center_on_index(&mut self, index: usize, len: usize, plot_w: f32) {
        if len == 0 || plot_w <= 1.0 {
            self.right_offset = DEFAULT_RIGHT_OFFSET;
            return;
        }
        let idx = index.min(len - 1);
        let half_cap = self.visible_capacity(plot_w) * 0.5;
        let raw = half_cap - 0.5 - ((len - 1 - idx) as f64);
        self.right_offset = Self::clamp_right_offset_for_step(raw, self.step_px, len, plot_w);
    }

    pub fn jump_to_latest(&mut self, len: usize, plot_w: f32) {
        self.right_offset = DEFAULT_RIGHT_OFFSET;
        self.clamp(len, plot_w);
    }

    pub fn pan_pane_y(
        &mut self,
        pane: PaneId,
        start_range: (f64, f64),
        dy_px: f32,
        draw_h: f32,
    ) -> bool {
        if pane == PaneId::Vol || draw_h <= 1.0 || !dy_px.is_finite() {
            return false;
        }
        if !(start_range.0.is_finite() && start_range.1.is_finite()) {
            return false;
        }
        let span = (start_range.1 - start_range.0).max(1e-9);
        let delta_val = (f64::from(dy_px) / f64::from(draw_h)) * span;
        let next = (start_range.0 + delta_val, start_range.1 + delta_val);
        self.y_manual.set(pane, Some(next));
        true
    }

    pub fn scale_pane_y(&mut self, pane: PaneId, start_range: (f64, f64), dy_px: f32) -> bool {
        if !dy_px.is_finite() {
            return false;
        }
        let factor = (f64::from(dy_px) / 140.0).exp().clamp(0.05, 20.0);
        self.apply_y_scale_factor(pane, start_range, factor)
    }

    pub fn wheel_scale_pane_y(
        &mut self,
        pane: PaneId,
        current_range: (f64, f64),
        delta: f32,
    ) -> bool {
        if !delta.is_finite() || delta.abs() < 1e-4 {
            return false;
        }
        let factor = if delta > 0.0 { 1.0 / 1.12 } else { 1.12 };
        self.apply_y_scale_factor(pane, current_range, factor)
    }

    fn apply_y_scale_factor(
        &mut self,
        pane: PaneId,
        base_range: (f64, f64),
        factor: f64,
    ) -> bool {
        if !(base_range.0.is_finite() && base_range.1.is_finite() && factor.is_finite()) {
            return false;
        }
        let next = if pane == PaneId::Vol {
            let top = base_range.1.max(1e-6);
            let next_top = (top * factor).clamp(1e-6, 1e18);
            (0.0, next_top)
        } else {
            let lo = base_range.0.min(base_range.1);
            let hi = base_range.0.max(base_range.1);
            let mid = 0.5 * (lo + hi);
            let half = ((hi - lo) * 0.5).max(1e-9);
            let next_half = (half * factor).clamp(1e-9, 1e15);
            (mid - next_half, mid + next_half)
        };
        self.y_manual.set(pane, Some(next));
        true
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NiceTick {
    pub domain: f64,
    pub y: f32,
    pub label: SmolStr,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct YTransform {
    pub mode: PriceScaleMode,
    pub domain_min: f64,
    pub domain_max: f64,
    pub percent_base: f64,
    pub draw_y: f32,
    pub draw_h: f32,
}

impl YTransform {
    pub fn new(
        mode: PriceScaleMode,
        raw_min: f64,
        raw_max: f64,
        percent_base: f64,
        draw_y: f32,
        draw_h: f32,
        padded: bool,
    ) -> Self {
        let (mut dmin, mut dmax) = if raw_min.is_finite() && raw_max.is_finite() {
            if raw_min <= raw_max {
                (raw_min, raw_max)
            } else {
                (raw_max, raw_min)
            }
        } else {
            (0.0, 1.0)
        };

        let span = (dmax - dmin).abs();
        if span <= 1e-12 {
            let pad = match mode {
                PriceScaleMode::Log => 0.05,
                _ => (dmax.abs() * 0.01).max(0.5),
            };
            dmin -= pad;
            dmax += pad;
        } else if padded {
            let pad = span * 0.06;
            dmin -= pad;
            dmax += pad;
        }

        let safe_base = if percent_base.is_finite() && percent_base.abs() > 1e-12 {
            percent_base
        } else {
            1.0
        };

        Self {
            mode,
            domain_min: dmin,
            domain_max: dmax,
            percent_base: safe_base,
            draw_y,
            draw_h: draw_h.max(1.0),
        }
    }

    #[inline]
    pub fn scale_y(&self) -> f64 {
        let span = (self.domain_max - self.domain_min).max(1e-12);
        f64::from(self.draw_h) / span
    }

    #[inline]
    pub fn domain_to_y(&self, domain_val: f64) -> f32 {
        let scale = self.scale_y();
        (self.domain_max - domain_val).mul_add(scale, f64::from(self.draw_y)) as f32
    }

    #[inline]
    pub fn price_to_y(&self, price: f64) -> f32 {
        let domain = match self.mode {
            PriceScaleMode::Linear | PriceScaleMode::Percent => price,
            PriceScaleMode::Log => {
                if price > 0.0 {
                    price.ln()
                } else {
                    self.domain_min
                }
            }
        };
        self.domain_to_y(domain)
    }

    #[inline]
    pub fn y_to_domain(&self, y: f32) -> f64 {
        let frac = f64::from(y - self.draw_y) / f64::from(self.draw_h);
        self.domain_max - frac * (self.domain_max - self.domain_min)
    }

    #[inline]
    pub fn y_to_price(&self, y: f32) -> f64 {
        let domain = self.y_to_domain(y);
        match self.mode {
            PriceScaleMode::Linear | PriceScaleMode::Percent => domain,
            PriceScaleMode::Log => domain.exp(),
        }
    }

    pub fn format_domain_label(&self, domain_val: f64, price_decimals: usize) -> SmolStr {
        match self.mode {
            PriceScaleMode::Linear => format_price(domain_val, price_decimals),
            PriceScaleMode::Percent => {
                let pct = (domain_val - self.percent_base) / self.percent_base * 100.0;
                format_percent(pct, 2, true)
            }
            PriceScaleMode::Log => format_price(domain_val.exp(), price_decimals),
        }
    }

    pub fn format_price_label(&self, price: f64, price_decimals: usize) -> SmolStr {
        match self.mode {
            PriceScaleMode::Linear | PriceScaleMode::Log => format_price(price, price_decimals),
            PriceScaleMode::Percent => {
                let pct = (price - self.percent_base) / self.percent_base * 100.0;
                format_percent(pct, 2, true)
            }
        }
    }

    pub fn format_pane_value(
        &self,
        pane: PaneId,
        domain_val: f64,
        price_decimals: usize,
    ) -> SmolStr {
        match pane {
            PaneId::Main => self.format_domain_label(domain_val, price_decimals),
            PaneId::Vol => format_compact_volume(domain_val.max(0.0)),
            PaneId::Macd => {
                let span = (self.domain_max - self.domain_min).abs();
                let decs = adaptive_decimals_for_span(span, price_decimals.min(4));
                format_price(clean_neg_zero(domain_val), decs)
            }
            PaneId::Rsi | PaneId::Kdj => {
                let span = (self.domain_max - self.domain_min).abs();
                let decs = if span < 2.0 { 2 } else { 1 };
                format_fixed(clean_neg_zero(domain_val), decs)
            }
        }
    }

    pub fn nice_ticks(&self, pane: PaneId, pane_h: f32, price_decimals: usize) -> Vec<NiceTick> {
        if pane_h <= 16.0 {
            return Vec::new();
        }
        let target = ((self.draw_h / 44.0).floor() as usize).clamp(2, 7);
        let vis_top_domain = self.y_to_domain(8.0);
        let vis_bot_domain = self.y_to_domain((pane_h - 8.0).max(8.0));
        let vis_min = vis_top_domain.min(vis_bot_domain);
        let vis_max = vis_top_domain.max(vis_bot_domain);
        if !(vis_min.is_finite() && vis_max.is_finite()) || vis_max <= vis_min + 1e-15 {
            return Vec::new();
        }

        let mut raw: Vec<(f64, SmolStr)> = Vec::with_capacity(target + 4);
        match (pane, self.mode) {
            (PaneId::Main, PriceScaleMode::Percent) => {
                let pct_min = (vis_min - self.percent_base) / self.percent_base * 100.0;
                let pct_max = (vis_max - self.percent_base) / self.percent_base * 100.0;
                let (pcts, _) = collect_linear_nice(pct_min, pct_max, target, false);
                for pct in pcts {
                    let domain = self.percent_base * (1.0 + pct / 100.0);
                    raw.push((domain, format_percent(clean_neg_zero(pct), 2, true)));
                }
            }
            (PaneId::Main, PriceScaleMode::Log) => {
                let p_min = vis_min.exp();
                let p_max = vis_max.exp();
                if p_min.is_finite() && p_max.is_finite() && p_min > 0.0 && p_max > p_min {
                    let prices = if p_max / p_min > 4.0 {
                        collect_log_decade_nice(p_min, p_max, target)
                    } else {
                        collect_linear_nice(p_min, p_max, target, true).0
                    };
                    for p in prices {
                        if p > 0.0 && p.is_finite() {
                            raw.push((p.ln(), format_price(p, price_decimals)));
                        }
                    }
                }
            }
            _ => {
                let non_negative = pane == PaneId::Vol;
                let (vals, step) = collect_linear_nice(vis_min, vis_max, target, non_negative);
                for v in vals {
                    let clean_v = clean_neg_zero(v);
                    let label = match pane {
                        PaneId::Main => format_price(clean_v, price_decimals),
                        PaneId::Vol => format_compact_volume(clean_v.max(0.0)),
                        PaneId::Macd => {
                            let decs = adaptive_decimals_for_step(step, price_decimals.min(4));
                            format_price(clean_v, decs)
                        }
                        PaneId::Rsi | PaneId::Kdj => format_oscillator_tick(clean_v, step),
                    };
                    raw.push((v, label));
                }
            }
        }

        let mut projected: Vec<NiceTick> = raw
            .into_iter()
            .filter_map(|(domain, label)| {
                let y = self.domain_to_y(domain);
                if y.is_finite() && y >= 8.0 && y <= pane_h - 8.0 {
                    Some(NiceTick { domain, y, label })
                } else {
                    None
                }
            })
            .collect();
        projected.sort_by(|a, b| a.y.total_cmp(&b.y));

        let mut out = Vec::with_capacity(projected.len());
        let mut last_y = f32::NEG_INFINITY;
        for tick in projected {
            if (tick.y - last_y).abs() >= 18.0 {
                last_y = tick.y;
                out.push(tick);
            }
        }
        out
    }
}

fn collect_linear_nice(
    raw_min: f64,
    raw_max: f64,
    target: usize,
    non_negative: bool,
) -> (Vec<f64>, f64) {
    let lo = if non_negative {
        raw_min.max(0.0)
    } else {
        raw_min
    };
    let hi = raw_max;
    if !(lo.is_finite() && hi.is_finite()) || hi <= lo + 1e-15 {
        return (Vec::new(), 1.0);
    }
    let eps = (hi - lo) * 1e-6;
    let min_wanted = (target / 2).max(2);
    let try_count = |count: usize| -> (Vec<f64>, f64) {
        let scale = compute_nice_scale(lo, hi, count);
        let filtered: Vec<f64> = scale
            .ticks
            .into_iter()
            .filter(|&v| v >= lo - eps && v <= hi + eps && (!non_negative || v >= -eps))
            .map(|v| if non_negative && v < 0.0 { 0.0 } else { v })
            .collect();
        (filtered, scale.step)
    };

    let (first, step1) = try_count(target.clamp(2, 12));
    if first.len() >= min_wanted {
        return (first, step1);
    }
    let (second, step2) = try_count((target * 2).clamp(4, 12));
    if second.len() >= min_wanted {
        return (second, step2);
    }

    let mut sub_step = step2;
    for _ in 0..3 {
        sub_step = (sub_step * 0.5).max(1e-12);
        let start_k = (lo / sub_step).ceil() as i64;
        let end_k = (hi / sub_step).floor() as i64;
        if end_k >= start_k && (end_k - start_k) <= 24 {
            let sub: Vec<f64> = (start_k..=end_k)
                .map(|k| k as f64 * sub_step)
                .filter(|&v| !non_negative || v >= 0.0)
                .collect();
            if sub.len() >= min_wanted {
                return (sub, sub_step);
            }
        }
    }

    if second.len() >= 2 {
        return (second, step2);
    }
    if first.len() >= 2 {
        return (first, step1);
    }

    let mid = 0.5 * (lo + hi);
    (vec![lo, mid, hi], (hi - lo) * 0.5)
}

fn collect_log_decade_nice(p_min: f64, p_max: f64, target: usize) -> Vec<f64> {
    let min_exp = p_min.log10().floor() as i32;
    let max_exp = p_max.log10().ceil() as i32;
    let mut mults: &[f64] = &[1.0, 2.0, 5.0];
    if (max_exp - min_exp) as usize * 3 > target * 2 {
        mults = &[1.0, 3.0];
    }
    if (max_exp - min_exp) as usize * 2 > target * 2 {
        mults = &[1.0];
    }
    let mut out = Vec::new();
    for exp in min_exp..=max_exp {
        let base = 10f64.powi(exp);
        if !base.is_finite() || base <= 0.0 {
            continue;
        }
        for &m in mults {
            let p = base * m;
            if p >= p_min * (1.0 - 1e-6) && p <= p_max * (1.0 + 1e-6) {
                out.push(p);
            }
        }
    }
    if out.len() < 2 {
        return collect_linear_nice(p_min, p_max, target, true).0;
    }
    out
}

fn clean_neg_zero(v: f64) -> f64 {
    if v.abs() < 1e-12 { 0.0 } else { v }
}

fn adaptive_decimals_for_step(step: f64, base_decimals: usize) -> usize {
    if !step.is_finite() || step <= 0.0 {
        return base_decimals;
    }
    let needed = if step >= 1.0 {
        0
    } else {
        (-step.log10().floor()).max(0.0) as usize
    };
    needed.max(base_decimals.min(2)).min(6)
}

fn adaptive_decimals_for_span(span: f64, base_decimals: usize) -> usize {
    if !span.is_finite() || span <= 0.0 {
        return base_decimals;
    }
    adaptive_decimals_for_step(span / 10.0, base_decimals)
}

fn format_oscillator_tick(val: f64, step: f64) -> SmolStr {
    if step >= 1.0 && (val - val.round()).abs() < 1e-6 {
        format_smolstr!("{:.0}", val.round())
    } else if step >= 0.1 {
        format_smolstr!("{val:.1}")
    } else {
        format_smolstr!("{val:.2}")
    }
}

fn format_fixed(val: f64, decimals: usize) -> SmolStr {
    match decimals {
        0 => format_smolstr!("{val:.0}"),
        1 => format_smolstr!("{val:.1}"),
        2 => format_smolstr!("{val:.2}"),
        3 => format_smolstr!("{val:.3}"),
        _ => format_smolstr!("{val:.4}"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneSlotRect {
    pub pane: PaneId,
    pub top: f32,
    pub height: f32,
    pub draw_top: f32,
    pub draw_height: f32,
}

impl Default for PaneSlotRect {
    fn default() -> Self {
        Self {
            pane: PaneId::Main,
            top: 0.0,
            height: 0.0,
            draw_top: 0.0,
            draw_height: 0.0,
        }
    }
}

impl PaneSlotRect {
    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneDivider {
    pub divider_index: usize,
    pub upper_pane: PaneId,
    pub lower_pane: PaneId,
    pub y: f32,
}

impl Default for PaneDivider {
    fn default() -> Self {
        Self {
            divider_index: 0,
            upper_pane: PaneId::Main,
            lower_pane: PaneId::Vol,
            y: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneLayout {
    pub panes: [PaneSlotRect; MAX_PANES],
    pub count: usize,
    pub dividers: [PaneDivider; MAX_SPLITTERS],
    pub divider_count: usize,
}

impl Default for PaneLayout {
    fn default() -> Self {
        Self {
            panes: [PaneSlotRect::default(); MAX_PANES],
            count: 0,
            dividers: [PaneDivider::default(); MAX_SPLITTERS],
            divider_count: 0,
        }
    }
}

impl PaneLayout {
    pub fn active_panes(&self) -> &[PaneSlotRect] {
        &self.panes[..self.count]
    }

    pub fn active_dividers(&self) -> &[PaneDivider] {
        &self.dividers[..self.divider_count]
    }

    pub fn slot_of(&self, pane: PaneId) -> Option<usize> {
        self.active_panes().iter().position(|r| r.pane == pane)
    }

    pub fn rect_of(&self, pane: PaneId) -> Option<PaneSlotRect> {
        self.active_panes().iter().copied().find(|r| r.pane == pane)
    }
}

pub fn effective_min_heights(usable_h: f32, active: &[PaneId]) -> [f32; MAX_PANES] {
    let count = active.len().min(MAX_PANES);
    let mut mins = [0.0f32; MAX_PANES];
    let mut sum = 0.0f32;
    for i in 0..count {
        let m = if active[i].is_main() {
            MIN_MAIN_PANE_HEIGHT
        } else {
            MIN_SUB_PANE_HEIGHT
        };
        mins[i] = m;
        sum += m;
    }
    if sum > usable_h && sum > 0.0 {
        let scale = usable_h / sum;
        for m in mins.iter_mut().take(count) {
            *m *= scale;
        }
    }
    mins
}

pub fn allocate_panes(stack_h: f32, active: &[PaneId], weights: PaneWeights) -> PaneLayout {
    let count = active.len().min(MAX_PANES);
    if count == 0 {
        return PaneLayout::default();
    }
    let stack_h = stack_h.max(20.0);
    let divider_count = count - 1;
    let total_gap = PANE_GAP_PX * (divider_count as f32);
    let usable_h = (stack_h - total_gap).max(20.0);
    let mins = effective_min_heights(usable_h, &active[..count]);

    let mut raw_h = [0.0f64; MAX_PANES];
    let mut pinned = [false; MAX_PANES];
    let mut remaining_h = f64::from(usable_h);

    for _ in 0..count {
        let mut free_weight = 0.0f64;
        for i in 0..count {
            if !pinned[i] {
                free_weight += f64::from(weights.get(active[i]).max(1));
            }
        }
        if free_weight <= 0.0 {
            break;
        }
        let mut newly_pinned = false;
        for i in 0..count {
            if pinned[i] {
                continue;
            }
            let h = remaining_h * (f64::from(weights.get(active[i]).max(1)) / free_weight);
            if h < f64::from(mins[i]) {
                raw_h[i] = f64::from(mins[i]);
                pinned[i] = true;
                remaining_h = (remaining_h - raw_h[i]).max(0.0);
                newly_pinned = true;
            } else {
                raw_h[i] = h;
            }
        }
        if !newly_pinned {
            break;
        }
    }

    let mut heights = [0.0f32; MAX_PANES];
    let mut cum_f = 0.0f64;
    let mut prev_px = 0.0f32;
    for i in 0..count {
        cum_f += raw_h[i];
        let next_px = if i + 1 == count {
            usable_h
        } else {
            let max_here = (usable_h - (count - 1 - i) as f32).max(prev_px + 1.0);
            (cum_f.round() as f32).clamp(prev_px + 1.0, max_here)
        };
        heights[i] = (next_px - prev_px).max(1.0);
        prev_px = next_px;
    }

    let mut panes = [PaneSlotRect::default(); MAX_PANES];
    let mut dividers = [PaneDivider::default(); MAX_SPLITTERS];
    let mut cursor_y = 0.0f32;
    for i in 0..count {
        let pane = active[i];
        let h = heights[i];
        let (top_pad, bot_pad) = if pane.is_main() {
            (MAIN_LEGEND_TOP_PAD.min(h * 0.25), 6.0)
        } else {
            (SUB_LEGEND_TOP_PAD.min(h * 0.28), 4.0)
        };
        panes[i] = PaneSlotRect {
            pane,
            top: cursor_y,
            height: h,
            draw_top: top_pad,
            draw_height: (h - top_pad - bot_pad).max(6.0),
        };
        cursor_y += h;
        if i < divider_count {
            dividers[i] = PaneDivider {
                divider_index: i,
                upper_pane: pane,
                lower_pane: active[i + 1],
                y: cursor_y + PANE_GAP_PX * 0.5,
            };
            cursor_y += PANE_GAP_PX;
        }
    }

    PaneLayout {
        panes,
        count,
        dividers,
        divider_count,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn resize_adjacent_pane_weights(
    weights: &mut PaneWeights,
    upper: PaneId,
    lower: PaneId,
    start_upper_h: f32,
    start_lower_h: f32,
    start_upper_w: u32,
    start_lower_w: u32,
    dy_px: f32,
    min_upper_h: f32,
    min_lower_h: f32,
) -> bool {
    let pair_h = (start_upper_h + start_lower_h).max(1.0);
    let pair_w = start_upper_w.saturating_add(start_lower_w);
    if pair_w < PANE_WEIGHT_MIN * 2 {
        return false;
    }
    let eff_min_upper = min_upper_h.min(pair_h * 0.5);
    let eff_min_lower = min_lower_h.min(pair_h * 0.5);
    let max_upper_h = (pair_h - eff_min_lower).max(eff_min_upper);
    let next_upper_h = (start_upper_h + dy_px).clamp(eff_min_upper, max_upper_h);

    let ratio = (f64::from(next_upper_h) / f64::from(pair_h)).clamp(0.0, 1.0);
    let lo_w = PANE_WEIGHT_MIN.max(pair_w.saturating_sub(PANE_WEIGHT_MAX));
    let hi_w = pair_w
        .saturating_sub(PANE_WEIGHT_MIN)
        .min(PANE_WEIGHT_MAX)
        .max(lo_w);
    let next_upper_w = ((f64::from(pair_w) * ratio).round() as u32).clamp(lo_w, hi_w);
    let next_lower_w = pair_w - next_upper_w;

    if weights.get(upper) == next_upper_w && weights.get(lower) == next_lower_w {
        return false;
    }
    weights.set(upper, next_upper_w);
    weights.set(lower, next_lower_w);
    true
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LodBar {
    pub x_center: f32,
    pub start_idx: usize,
    pub end_idx: usize,
    pub agg: LodAggregate,
}

pub fn build_lod_bars(
    store: &CandleStore,
    viewport: &ChartViewport,
    plot_w: f32,
    vis_start: usize,
    vis_end: usize,
    out: &mut Vec<LodBar>,
) {
    out.clear();
    if vis_start >= vis_end || plot_w <= 1.0 {
        return;
    }
    let len = store.len();
    let proj = viewport.x_projection(len, plot_w);
    let bucket_px = 2.0f32;
    let bars_per_bucket = (bucket_px / viewport.step_px.max(0.25)).ceil().max(2.0) as usize;
    let open = store.open();
    let high = store.high();
    let low = store.low();
    let close = store.close();
    let volume = store.volume();

    let mut idx = vis_start;
    while idx < vis_end {
        let next = (idx + bars_per_bucket).min(vis_end);
        let agg = simd_kernels::lod_aggregate_ohlcv(open, high, low, close, volume, idx, next);
        let x0 = proj.index_to_x(idx);
        let x1 = proj.index_to_x(next - 1);
        out.push(LodBar {
            x_center: 0.5 * (x0 + x1),
            start_idx: idx,
            end_idx: next,
            agg,
        });
        idx = next;
    }
}
