use smol_str::SmolStr;
use ui::kit::format::{format_percent, format_price};

use crate::{
    config::{CandlestickIndicatorConfig, IndicatorKind, PriceScaleMode, SubplotWeights},
    simd_kernels::{self, LodAggregate},
    store::{CandleStore, DEFAULT_STEP_PX, MAX_STEP_PX, MIN_STEP_PX},
};

pub const RIGHT_MARGIN_SLOTS: f32 = 1.5;
pub const BAND_GAP_PX: f32 = 4.0;
pub const SUB_LEGEND_TOP_PAD: f32 = 20.0;
pub const MAIN_LEGEND_TOP_PAD: f32 = 40.0;
pub const LOD_THRESHOLD_STEP_PX: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartViewport {
    pub step_px: f32,
    pub scroll_offset: f32,
    pub x_custom_zoom: bool,
    pub y_manual: Option<(f64, f64)>,
}

impl Default for ChartViewport {
    fn default() -> Self {
        Self {
            step_px: DEFAULT_STEP_PX,
            scroll_offset: 0.0,
            x_custom_zoom: false,
            y_manual: None,
        }
    }
}

impl ChartViewport {
    pub fn reset_x(&mut self, len: usize, plot_w: f32) {
        self.step_px = DEFAULT_STEP_PX;
        self.scroll_offset = 0.0;
        self.x_custom_zoom = false;
        self.clamp(len, plot_w);
    }

    pub fn reset_y(&mut self) {
        self.y_manual = None;
    }

    pub fn has_custom_x(&self) -> bool {
        self.x_custom_zoom
    }

    pub fn has_custom_y(&self) -> bool {
        self.y_manual.is_some()
    }

    pub fn is_at_latest(&self) -> bool {
        self.scroll_offset <= 0.5
    }

    pub fn body_width(&self) -> f32 {
        let max_w = (self.step_px - 0.5).max(1.0);
        (self.step_px * 0.70).clamp(1.0, max_w)
    }

    pub fn visible_capacity(&self, plot_w: f32) -> f32 {
        (plot_w / self.step_px.max(MIN_STEP_PX)).max(1.0)
    }

    pub fn max_scroll(&self, len: usize, plot_w: f32) -> f32 {
        let cap = self.visible_capacity(plot_w);
        ((len as f32) - (cap * 0.25).max(2.0)).max(0.0)
    }

    pub fn clamp(&mut self, len: usize, plot_w: f32) {
        self.step_px = self.step_px.clamp(MIN_STEP_PX, MAX_STEP_PX);
        let max_s = self.max_scroll(len, plot_w);
        self.scroll_offset = self.scroll_offset.clamp(0.0, max_s);
    }

    pub fn visible_range(&self, len: usize, plot_w: f32) -> (usize, usize) {
        if len == 0 || plot_w <= 1.0 {
            return (0, 0);
        }
        let right_edge = (len as f32 - 1.0) - self.scroll_offset;
        let vis_bars = (plot_w / self.step_px.max(MIN_STEP_PX)).ceil() + 3.0;
        let left_edge = right_edge - vis_bars;
        let start = (left_edge.floor().max(0.0) as usize).min(len - 1);
        let end = ((right_edge.ceil() + 2.0).max(0.0) as usize).min(len);
        (start, end.max(start + 1).min(len))
    }

    pub fn index_to_x(&self, index: usize, len: usize, plot_w: f32) -> f32 {
        if len == 0 {
            return 0.0;
        }
        let right_anchor = plot_w - self.step_px * RIGHT_MARGIN_SLOTS;
        let dist_from_right = (len as f32 - 1.0 - index as f32) - self.scroll_offset;
        right_anchor - dist_from_right * self.step_px
    }

    pub fn x_to_index(&self, x: f32, len: usize, plot_w: f32) -> Option<usize> {
        if len == 0 {
            return None;
        }
        let right_anchor = plot_w - self.step_px * RIGHT_MARGIN_SLOTS;
        let dist_from_right = (right_anchor - x) / self.step_px.max(MIN_STEP_PX);
        let raw = (len as f32 - 1.0) - self.scroll_offset - dist_from_right;
        let rounded = raw.round();
        if rounded < 0.0 || rounded > (len as f32 - 1.0) {
            return None;
        }
        Some(rounded as usize)
    }

    pub fn pan_from(&mut self, start_scroll: f32, dx: f32, len: usize, plot_w: f32) -> bool {
        let next = (start_scroll + dx / self.step_px.max(MIN_STEP_PX))
            .clamp(0.0, self.max_scroll(len, plot_w));
        if (next - self.scroll_offset).abs() > 1e-4 {
            self.scroll_offset = next;
            true
        } else {
            false
        }
    }

    pub fn zoom_at(&mut self, delta: f32, anchor_x: f32, len: usize, plot_w: f32) -> bool {
        if len == 0 || plot_w <= 1.0 || delta.abs() < 1e-4 {
            return false;
        }
        let factor = if delta > 0.0 { 1.12 } else { 1.0 / 1.12 };
        self.apply_zoom_factor(factor, anchor_x, len, plot_w)
    }

    pub fn zoom_from_axis_drag(
        &mut self,
        start_step: f32,
        start_scroll: f32,
        dx: f32,
        len: usize,
        plot_w: f32,
    ) -> bool {
        if len == 0 || plot_w <= 1.0 {
            return false;
        }
        let factor = (1.0 + dx / 180.0).clamp(0.15, 6.0);
        let next_step = (start_step * factor).clamp(MIN_STEP_PX, MAX_STEP_PX);
        if (next_step - self.step_px).abs() < 1e-4 {
            return false;
        }
        let anchor_x = plot_w * 0.5;
        let old_right = plot_w - start_step * RIGHT_MARGIN_SLOTS;
        let anchor_dist = (old_right - anchor_x) / start_step.max(MIN_STEP_PX);
        let anchor_bar = (len as f32 - 1.0) - start_scroll - anchor_dist;

        let new_right = plot_w - next_step * RIGHT_MARGIN_SLOTS;
        let new_dist = (new_right - anchor_x) / next_step.max(MIN_STEP_PX);
        let next_scroll = ((len as f32 - 1.0) - anchor_bar - new_dist)
            .clamp(0.0, self.max_scroll_for_step(next_step, len, plot_w));

        self.step_px = next_step;
        self.scroll_offset = next_scroll;
        self.x_custom_zoom = true;
        true
    }

    fn apply_zoom_factor(&mut self, factor: f32, anchor_x: f32, len: usize, plot_w: f32) -> bool {
        let old_step = self.step_px;
        let next_step = (old_step * factor).clamp(MIN_STEP_PX, MAX_STEP_PX);
        if (next_step - old_step).abs() < 1e-4 {
            return false;
        }
        let old_right = plot_w - old_step * RIGHT_MARGIN_SLOTS;
        let anchor_dist = (old_right - anchor_x) / old_step.max(MIN_STEP_PX);
        let anchor_bar = (len as f32 - 1.0) - self.scroll_offset - anchor_dist;

        let new_right = plot_w - next_step * RIGHT_MARGIN_SLOTS;
        let new_dist = (new_right - anchor_x) / next_step.max(MIN_STEP_PX);
        self.step_px = next_step;
        self.scroll_offset =
            ((len as f32 - 1.0) - anchor_bar - new_dist).clamp(0.0, self.max_scroll(len, plot_w));
        self.x_custom_zoom = true;
        true
    }

    fn max_scroll_for_step(&self, step: f32, len: usize, plot_w: f32) -> f32 {
        let cap = (plot_w / step.max(MIN_STEP_PX)).max(1.0);
        ((len as f32) - (cap * 0.25).max(2.0)).max(0.0)
    }

    pub fn center_on_index(&mut self, index: usize, len: usize, plot_w: f32) {
        if len == 0 || plot_w <= 1.0 {
            self.scroll_offset = 0.0;
            return;
        }
        let idx = index.min(len - 1);
        let half_vis = self.visible_capacity(plot_w) * 0.5;
        let target = ((len as f32 - 1.0) - idx as f32) - half_vis;
        self.scroll_offset = target.clamp(0.0, self.max_scroll(len, plot_w));
    }

    pub fn jump_to_latest(&mut self) {
        self.scroll_offset = 0.0;
    }

    pub fn pan_manual_y(&mut self, start_range: (f64, f64), dy_px: f32, draw_h: f32) -> bool {
        if draw_h <= 1.0 {
            return false;
        }
        let span = (start_range.1 - start_range.0).max(1e-9);
        let delta_val = (f64::from(dy_px) / f64::from(draw_h)) * span;
        let next = (start_range.0 + delta_val, start_range.1 + delta_val);
        self.y_manual = Some(next);
        true
    }

    pub fn scale_manual_y(&mut self, start_range: (f64, f64), dy_px: f32) -> bool {
        let mid = 0.5 * (start_range.0 + start_range.1);
        let half = ((start_range.1 - start_range.0) * 0.5).max(1e-9);
        let factor = (1.0 + f64::from(dy_px) / 140.0).clamp(0.1, 10.0);
        let next_half = half * factor;
        self.y_manual = Some((mid - next_half, mid + next_half));
        true
    }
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

    pub fn tick_domains(&self, count: usize) -> Vec<f64> {
        let count = count.max(2);
        let mut out = Vec::with_capacity(count);
        let span = self.domain_max - self.domain_min;
        for i in 0..count {
            let frac = i as f64 / (count - 1) as f64;
            out.push(self.domain_max - frac * span);
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlotBand {
    pub kind: Option<IndicatorKind>,
    pub top: f32,
    pub height: f32,
    pub draw_top: f32,
    pub draw_height: f32,
}

impl PlotBand {
    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }

    pub fn contains_y(&self, y: f32) -> bool {
        y >= self.top && y <= self.bottom()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandDivider {
    pub subplot_index: usize,
    pub subplot_kind: IndicatorKind,
    pub y: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BandLayout {
    pub main: PlotBand,
    pub subs: Vec<PlotBand>,
    pub dividers: Vec<BandDivider>,
}

impl Default for PlotBand {
    fn default() -> Self {
        Self {
            kind: None,
            top: 0.0,
            height: 0.0,
            draw_top: 0.0,
            draw_height: 0.0,
        }
    }
}

pub fn allocate_bands(
    plot_h: f32,
    indicators: &CandlestickIndicatorConfig,
    weights: SubplotWeights,
) -> BandLayout {
    let plot_h = plot_h.max(20.0);
    let (enabled_arr, sub_count) = indicators.enabled_subplots();
    if sub_count == 0 {
        let draw_top = MAIN_LEGEND_TOP_PAD.min(plot_h * 0.25);
        let draw_h = (plot_h - draw_top - 8.0).max(8.0);
        return BandLayout {
            main: PlotBand {
                kind: None,
                top: 0.0,
                height: plot_h,
                draw_top,
                draw_height: draw_h,
            },
            subs: Vec::new(),
            dividers: Vec::new(),
        };
    }

    let total_gap = BAND_GAP_PX * (sub_count as f32);
    let usable_h = (plot_h - total_gap).max(20.0);

    let mut raw_sub_fracs = [0.0f32; 4];
    let mut sum_sub_frac = 0.0f32;
    for i in 0..sub_count {
        let f = f32::from(weights.get(enabled_arr[i])) / 1000.0;
        raw_sub_fracs[i] = f;
        sum_sub_frac += f;
    }

    let max_sub_total = 0.62f32;
    let scale = if sum_sub_frac > max_sub_total {
        max_sub_total / sum_sub_frac
    } else {
        1.0
    };

    let mut sub_heights = [0.0f32; 4];
    let mut used_sub_h = 0.0f32;
    for i in 0..sub_count {
        let h = (usable_h * raw_sub_fracs[i] * scale).max(28.0);
        sub_heights[i] = h;
        used_sub_h += h;
    }

    let min_main = (usable_h * 0.35).max(40.0);
    if usable_h - used_sub_h < min_main && used_sub_h > 0.0 {
        let avail = (usable_h - min_main).max(16.0);
        let shrink = avail / used_sub_h;
        used_sub_h = 0.0;
        for h in &mut sub_heights[..sub_count] {
            *h = (*h * shrink).max(12.0);
            used_sub_h += *h;
        }
    }

    let main_h = (usable_h - used_sub_h).max(20.0);
    let main_pad = MAIN_LEGEND_TOP_PAD.min(main_h * 0.25);
    let main = PlotBand {
        kind: None,
        top: 0.0,
        height: main_h,
        draw_top: main_pad,
        draw_height: (main_h - main_pad - 6.0).max(8.0),
    };

    let mut subs = Vec::with_capacity(sub_count);
    let mut dividers = Vec::with_capacity(sub_count);
    let mut cursor_y = main_h;
    for i in 0..sub_count {
        let kind = enabled_arr[i];
        dividers.push(BandDivider {
            subplot_index: i,
            subplot_kind: kind,
            y: cursor_y + BAND_GAP_PX * 0.5,
        });
        cursor_y += BAND_GAP_PX;
        let h = sub_heights[i];
        let pad = SUB_LEGEND_TOP_PAD.min(h * 0.28);
        subs.push(PlotBand {
            kind: Some(kind),
            top: cursor_y,
            height: h,
            draw_top: cursor_y + pad,
            draw_height: (h - pad - 4.0).max(6.0),
        });
        cursor_y += h;
    }

    BandLayout {
        main,
        subs,
        dividers,
    }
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
        let x0 = viewport.index_to_x(idx, len, plot_w);
        let x1 = viewport.index_to_x(next - 1, len, plot_w);
        out.push(LodBar {
            x_center: 0.5 * (x0 + x1),
            start_idx: idx,
            end_idx: next,
            agg,
        });
        idx = next;
    }
}
