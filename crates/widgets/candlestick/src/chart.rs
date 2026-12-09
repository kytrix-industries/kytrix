use std::fmt::Write;

use market_participants_connector::market::timeframe::TimeFrame;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui_core::{
    chart::{BarInstance, ChartContent, ChartLayer, DiscInstance, PolylineLayer},
    color::Color,
    math::{LogicalPoint, px},
};
use ui_kit::{
    finance::{PlotRect, compute_nice_scale, push_horizontal_grid, push_vertical_crosshair},
    kit::{format_compact_volume, format_price},
    theme::{Appearance, Theme},
};

use crate::{
    config::CandlestickIndicatorConfig,
    indicator::ComputedIndicators,
    model::{CandlePoint, DEFAULT_CANDLE_WIDTH, MAX_CANDLE_WIDTH, MIN_CANDLE_WIDTH},
    time_axis::format_axis_tick,
};

const BAND_GAP: f32 = 6.0;
const LEGEND_HEADER_H: f32 = 16.0;
const MIN_Y_LABEL_GAP: f32 = 17.0;

#[derive(Clone, Copy, Debug)]
pub struct ChartViewport {
    pub candle_width: f32,
    pub scroll_offset: f32,
}

impl Default for ChartViewport {
    fn default() -> Self {
        Self {
            candle_width: DEFAULT_CANDLE_WIDTH,
            scroll_offset: 0.0,
        }
    }
}

impl ChartViewport {
    pub fn step_px(self) -> f32 {
        (self.candle_width * 1.35).max(self.candle_width + 2.0)
    }

    pub fn right_pad_px(self) -> f32 {
        self.step_px() * 1.2
    }

    pub fn max_scroll(self, count: usize, plot_w: f32) -> f32 {
        if count <= 1 {
            return 0.0;
        }
        let visible = (plot_w / self.step_px()).max(1.0);
        let min_on_screen = (visible * 0.25).min(count as f32).max(1.0);
        ((count as f32) - min_on_screen).max(0.0)
    }

    pub fn clamp(&mut self, count: usize, plot_w: f32) {
        self.candle_width = self.candle_width.clamp(MIN_CANDLE_WIDTH, MAX_CANDLE_WIDTH);
        self.scroll_offset = self
            .scroll_offset
            .clamp(0.0, self.max_scroll(count, plot_w));
    }

    pub fn index_to_x(self, idx: usize, count: usize, plot_w: f32) -> f32 {
        let last_idx = count.saturating_sub(1) as f32;
        let slots_from_right = last_idx - idx as f32 - self.scroll_offset;
        plot_w - self.right_pad_px() - (slots_from_right + 0.5) * self.step_px()
    }

    pub fn x_to_index(self, local_x: f32, count: usize, plot_w: f32) -> Option<usize> {
        if count == 0 {
            return None;
        }
        let slots_from_right = (plot_w - self.right_pad_px() - local_x) / self.step_px() - 0.5;
        let idx_f = (count - 1) as f32 - self.scroll_offset - slots_from_right;
        let idx = idx_f.round() as isize;
        if idx >= 0 && (idx as usize) < count {
            Some(idx as usize)
        } else {
            None
        }
    }

    pub fn visible_range(self, count: usize, plot_w: f32) -> (usize, usize) {
        if count == 0 {
            return (0, 0);
        }
        let step = self.step_px();
        let rpad = self.right_pad_px();
        let last_idx = (count - 1) as f32;
        let left_slots = (plot_w - rpad) / step;
        let right_slots = -rpad / step;
        let start = (last_idx - self.scroll_offset - left_slots - 1.0)
            .floor()
            .max(0.0) as usize;
        let end_inclusive = (last_idx - self.scroll_offset - right_slots + 1.0)
            .ceil()
            .clamp(0.0, last_idx) as usize;
        let end = (end_inclusive + 1).min(count);
        (start.min(end), end)
    }

    pub fn zoom_at(&mut self, delta: f32, anchor_x: f32, count: usize, plot_w: f32) -> bool {
        let factor = if delta < 0.0 {
            1.15
        } else if delta > 0.0 {
            1.0 / 1.15
        } else {
            return false;
        };
        let next_width = (self.candle_width * factor).clamp(MIN_CANDLE_WIDTH, MAX_CANDLE_WIDTH);
        if (next_width - self.candle_width).abs() < 1e-4 {
            return false;
        }
        if count > 0 && plot_w > 1.0 {
            let clamped_x = anchor_x.clamp(0.0, plot_w);
            let old_slots = (plot_w - self.right_pad_px() - clamped_x) / self.step_px() - 0.5;
            let anchor_idx = (count - 1) as f32 - self.scroll_offset - old_slots;
            self.candle_width = next_width;
            let new_slots = (plot_w - self.right_pad_px() - clamped_x) / self.step_px() - 0.5;
            self.scroll_offset = (count - 1) as f32 - anchor_idx - new_slots;
        } else {
            self.candle_width = next_width;
        }
        self.clamp(count, plot_w);
        true
    }

    pub fn pan_from(&mut self, start_scroll: f32, dx_px: f32, count: usize, plot_w: f32) -> bool {
        let prev = self.scroll_offset;
        self.scroll_offset = start_scroll + dx_px / self.step_px();
        self.clamp(count, plot_w);
        (self.scroll_offset - prev).abs() > 1e-4
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubPlotKind {
    Vol,
    Macd,
    Rsi,
    Kdj,
}

#[derive(Clone, Debug)]
pub struct YAxisLabel {
    pub y: f32,
    pub text: SmolStr,
    pub highlight_bg: Option<Color>,
    pub fg: Color,
}

#[derive(Clone, Debug)]
pub struct XAxisLabel {
    pub x: f32,
    pub text: SmolStr,
}

#[derive(Clone, Debug)]
pub struct BandLegend {
    pub y: f32,
    pub text: SmolStr,
    pub color: Color,
}

#[derive(Clone, Debug, Default)]
pub struct ChartRenderOutput {
    pub content: ChartContent,
    pub y_labels: Vec<YAxisLabel>,
    pub x_labels: Vec<XAxisLabel>,
    pub band_legends: Vec<BandLegend>,
    pub readout_index: Option<usize>,
    pub visible_start: usize,
}

pub struct ChartRenderInput<'a> {
    pub points: &'a [CandlePoint],
    pub indicators: &'a ComputedIndicators,
    pub indicator_config: &'a CandlestickIndicatorConfig,
    pub viewport: ChartViewport,
    pub timeframe: TimeFrame,
    pub time_zone: UtcOffset,
    pub price_decimals: usize,
    pub plot_width: f32,
    pub plot_height: f32,
    pub hover_local: Option<LogicalPoint>,
    pub theme: &'a Theme,
}

struct FrameContext<'a> {
    input: &'a ChartRenderInput<'a>,
    count: usize,
    vis_start: usize,
    vis_end: usize,
    readout_idx: usize,
    width: f32,
    height: f32,
    grid_color: Color,
}

struct SeriesStroke {
    color: Color,
    width: f32,
    glow: Option<(f32, f32)>,
}

struct AxisBand {
    outer: PlotRect,
    draw: PlotRect,
    y_min: f64,
    y_max: f64,
}

pub fn build_chart_scene(input: &ChartRenderInput<'_>) -> ChartRenderOutput {
    let mut out = ChartRenderOutput::default();
    let points = input.points;
    let w = input.plot_width.max(40.0);
    let h = input.plot_height.max(40.0);
    if points.is_empty() {
        return out;
    }

    let count = points.len();
    let (vis_start, vis_end) = input.viewport.visible_range(count, w);
    out.visible_start = vis_start;
    if vis_start >= vis_end {
        return out;
    }

    let hovered_idx = input
        .hover_local
        .and_then(|pos| input.viewport.x_to_index(pos.x.value(), count, w));
    let rightmost_visible = (vis_end.saturating_sub(1)).min(count - 1);
    let readout_idx = hovered_idx.unwrap_or(rightmost_visible);
    out.readout_index = Some(readout_idx);

    let sub_plots = enabled_sub_plots(input.indicator_config);
    let (main_band, sub_bands) = allocate_bands(w, h, &sub_plots);

    let palette = &input.theme.palette;
    let glow = palette.glow;
    let grid_color = match input.theme.config.appearance {
        Appearance::Dark => palette.divider.with_opacity(0.10),
        Appearance::Light => palette.divider.with_opacity(0.18),
    };
    let divider_color = palette.divider.with_opacity(0.42);
    let mut placed_y: Vec<f32> = Vec::with_capacity(16);

    let frame = FrameContext {
        input,
        count,
        vis_start,
        vis_end,
        readout_idx,
        width: w,
        height: h,
        grid_color,
    };

    let main_draw = inset_band(main_band);
    let (p_min, p_max) = compute_price_bounds(points, input.indicators, vis_start, vis_end);
    let max_ticks = ((main_draw.height / 42.0) as usize).clamp(3, 7);
    let scale = compute_nice_scale(p_min, p_max, max_ticks);
    let main_axis = AxisBand {
        outer: main_band,
        draw: main_draw,
        y_min: scale.min,
        y_max: scale.max,
    };

    let tick_ys: Vec<f32> = scale
        .ticks
        .iter()
        .map(|&v| main_draw.value_to_y(v, main_axis.y_min, main_axis.y_max))
        .filter(|&y| y >= main_draw.y && y <= main_draw.y + main_draw.height)
        .collect();
    push_horizontal_grid(&mut out.content, main_draw, &tick_ys, grid_color, true);

    let mut candle_bars = Vec::with_capacity(vis_end - vis_start);
    for (offset, pt) in points[vis_start..vis_end].iter().enumerate() {
        let idx = vis_start + offset;
        let cx = input.viewport.index_to_x(idx, count, w);
        if cx + input.viewport.candle_width < 0.0 || cx - input.viewport.candle_width > w {
            continue;
        }
        let col = input.theme.market_color(pt.is_up());
        let oy = main_draw.value_to_y(pt.open, main_axis.y_min, main_axis.y_max);
        let cy = main_draw.value_to_y(pt.close, main_axis.y_min, main_axis.y_max);
        let hy = main_draw.value_to_y(pt.high, main_axis.y_min, main_axis.y_max);
        let ly = main_draw.value_to_y(pt.low, main_axis.y_min, main_axis.y_max);
        let (body_open, body_close) = if (oy - cy).abs() < 1.5 {
            (oy - 0.75, oy + 0.75)
        } else {
            (oy, cy)
        };
        let bar = BarInstance::candle(
            cx,
            input.viewport.candle_width,
            body_open,
            body_close,
            hy,
            ly,
            col,
        );
        let bar = if idx + 1 == count {
            bar.with_glow(glow.active_candle_width, glow.active_candle_alpha)
        } else {
            bar.with_glow(glow.candle_width, glow.candle_alpha)
        };
        candle_bars.push(bar);
    }
    out.content.push_bars(candle_bars);

    for series in input
        .indicators
        .ma
        .iter()
        .chain(input.indicators.ema.iter())
    {
        let stroke = SeriesStroke {
            color: input.theme.series_color(usize::from(series.color_index)),
            width: 1.4,
            glow: Some((glow.line_width * 0.75, glow.line_alpha * 0.85)),
        };
        push_optional_series(&mut out.content, &frame, &main_axis, &series.values, stroke);
    }

    if let Some(last) = points.last() {
        let ly = main_draw
            .value_to_y(last.close, main_axis.y_min, main_axis.y_max)
            .clamp(main_draw.y, main_draw.y + main_draw.height);
        let lcol = input.theme.market_color(last.is_up());
        out.content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(0.0), px(ly)),
                    LogicalPoint::new(px(w), px(ly)),
                ],
                px(1.0),
                lcol.with_opacity(0.58),
            )
            .with_dash(4.0, 3.0),
        );
        let lx = input.viewport.index_to_x(count - 1, count, w);
        if lx >= 0.0 && lx <= w {
            out.content.layers.push(ChartLayer::Discs(vec![
                DiscInstance::new(LogicalPoint::new(px(lx), px(ly)), 2.6, lcol)
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
            ]));
        }
        try_push_y_label(
            &mut out.y_labels,
            &mut placed_y,
            ly,
            h,
            format_price(last.close, input.price_decimals),
            Some(lcol),
            palette.on_accent,
        );
    }

    if let Some(hover_pt) = input.hover_local
        && hover_pt.y.value() >= main_draw.y
        && hover_pt.y.value() <= main_draw.y + main_draw.height
    {
        let norm = 1.0 - ((hover_pt.y.value() - main_draw.y) / main_draw.height.max(1.0));
        let hover_price =
            main_axis.y_min + f64::from(norm.clamp(0.0, 1.0)) * (main_axis.y_max - main_axis.y_min);
        try_push_y_label(
            &mut out.y_labels,
            &mut placed_y,
            hover_pt.y.value(),
            h,
            format_price(hover_price, input.price_decimals),
            Some(palette.accent),
            palette.on_accent,
        );
    }

    for &tick in &scale.ticks {
        let ty = main_draw.value_to_y(tick, main_axis.y_min, main_axis.y_max);
        if ty >= main_draw.y && ty <= main_draw.y + main_draw.height {
            try_push_y_label(
                &mut out.y_labels,
                &mut placed_y,
                ty,
                h,
                format_price(tick, input.price_decimals),
                None,
                palette.text_muted,
            );
        }
    }

    if let Some(main_legend) =
        build_main_legend(input.indicators, readout_idx, input.price_decimals, w)
    {
        try_push_legend(
            &mut out.band_legends,
            main_axis.outer,
            h,
            main_legend,
            palette.text_secondary,
        );
    }

    for &(kind, band) in &sub_bands {
        let sep_y = (band.y - BAND_GAP * 0.5).max(0.0);
        out.content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(sep_y)),
                LogicalPoint::new(px(w), px(sep_y)),
            ],
            px(1.0),
            divider_color,
        ));

        match kind {
            SubPlotKind::Vol => render_vol_subplot(&mut out, &mut placed_y, &frame, band),
            SubPlotKind::Macd => render_macd_subplot(&mut out, &mut placed_y, &frame, band),
            SubPlotKind::Rsi => render_rsi_subplot(&mut out, &mut placed_y, &frame, band),
            SubPlotKind::Kdj => render_kdj_subplot(&mut out, &mut placed_y, &frame, band),
        }
    }

    if let Some(idx) = hovered_idx {
        let cx = input.viewport.index_to_x(idx, count, w);
        if cx >= 0.0 && cx <= w {
            let full_plot = PlotRect::new(0.0, 0.0, w, h);
            push_vertical_crosshair(
                &mut out.content,
                full_plot,
                cx,
                palette.text_muted.with_opacity(0.62),
            );
        }
        if let Some(hover_pt) = input.hover_local {
            let hy = hover_pt.y.value().clamp(0.0, h);
            out.content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(0.0), px(hy)),
                        LogicalPoint::new(px(w), px(hy)),
                    ],
                    px(1.0),
                    palette.text_muted.with_opacity(0.45),
                )
                .with_dash(4.0, 3.0),
            );
        }
    }

    out.x_labels = build_x_axis_labels(&frame);
    out
}

fn enabled_sub_plots(config: &CandlestickIndicatorConfig) -> Vec<SubPlotKind> {
    let mut subs = Vec::with_capacity(4);
    if config.vol.enabled {
        subs.push(SubPlotKind::Vol);
    }
    if config.macd.enabled {
        subs.push(SubPlotKind::Macd);
    }
    if config.rsi.enabled {
        subs.push(SubPlotKind::Rsi);
    }
    if config.kdj.enabled {
        subs.push(SubPlotKind::Kdj);
    }
    subs
}

fn allocate_bands(
    plot_w: f32,
    plot_h: f32,
    sub_plots: &[SubPlotKind],
) -> (PlotRect, Vec<(SubPlotKind, PlotRect)>) {
    let sub_count = sub_plots.len();
    if sub_count == 0 {
        return (PlotRect::new(0.0, 0.0, plot_w, plot_h), Vec::new());
    }
    let total_gap = BAND_GAP * sub_count as f32;
    let usable = (plot_h - total_gap).max(40.0);
    let main_ratio = match sub_count {
        1 => 0.74,
        2 => 0.60,
        3 => 0.52,
        _ => 0.44,
    };
    let main_h = (usable * main_ratio).max(32.0);
    let sub_h = ((usable - main_h) / sub_count as f32).max(20.0);
    let main_band = PlotRect::new(0.0, 0.0, plot_w, main_h);
    let mut subs = Vec::with_capacity(sub_count);
    let mut y = main_h + BAND_GAP;
    for &kind in sub_plots {
        subs.push((kind, PlotRect::new(0.0, y, plot_w, sub_h)));
        y += sub_h + BAND_GAP;
    }
    (main_band, subs)
}

fn inset_band(band: PlotRect) -> PlotRect {
    let top_pad = if band.height >= 42.0 {
        LEGEND_HEADER_H
    } else {
        4.0
    };
    let bottom_pad = 4.0;
    PlotRect::new(
        band.x,
        band.y + top_pad,
        band.width,
        (band.height - top_pad - bottom_pad).max(8.0),
    )
}

fn compute_price_bounds(
    points: &[CandlePoint],
    indicators: &ComputedIndicators,
    vis_start: usize,
    vis_end: usize,
) -> (f64, f64) {
    let mut min_p = f64::INFINITY;
    let mut max_p = f64::NEG_INFINITY;
    for pt in &points[vis_start..vis_end] {
        min_p = min_p.min(pt.low);
        max_p = max_p.max(pt.high);
    }
    for series in indicators.ma.iter().chain(indicators.ema.iter()) {
        for value in &series.values[vis_start..vis_end] {
            if let Some(v) = value
                && v.is_finite()
            {
                min_p = min_p.min(*v);
                max_p = max_p.max(*v);
            }
        }
    }
    if !min_p.is_finite() || !max_p.is_finite() {
        return (0.0, 1.0);
    }
    let span = (max_p - min_p).abs();
    let pad = if span > 1e-12 {
        span * 0.06
    } else {
        max_p.abs().max(1.0) * 0.02
    };
    ((min_p - pad).max(0.0), max_p + pad)
}

fn push_optional_series(
    content: &mut ChartContent,
    frame: &FrameContext<'_>,
    axis: &AxisBand,
    values: &[Option<f64>],
    stroke: SeriesStroke,
) {
    let mut seg: Vec<LogicalPoint> = Vec::new();
    for (offset, item) in values[frame.vis_start..frame.vis_end].iter().enumerate() {
        if let Some(val) = item
            && val.is_finite()
        {
            let idx = frame.vis_start + offset;
            let x = frame
                .input
                .viewport
                .index_to_x(idx, frame.count, frame.width);
            let y = axis.draw.value_to_y(*val, axis.y_min, axis.y_max);
            seg.push(LogicalPoint::new(px(x), px(y)));
        } else if seg.len() >= 2 {
            let mut line =
                PolylineLayer::new(std::mem::take(&mut seg), px(stroke.width), stroke.color);
            if let Some((gw, ga)) = stroke.glow {
                line = line.with_glow(gw, ga);
            }
            content.push_polyline(line);
        } else {
            seg.clear();
        }
    }
    if seg.len() >= 2 {
        let mut line = PolylineLayer::new(seg, px(stroke.width), stroke.color);
        if let Some((gw, ga)) = stroke.glow {
            line = line.with_glow(gw, ga);
        }
        content.push_polyline(line);
    }
}

fn render_vol_subplot(
    out: &mut ChartRenderOutput,
    placed_y: &mut Vec<f32>,
    frame: &FrameContext<'_>,
    band: PlotRect,
) {
    let draw = inset_band(band);
    let points = frame.input.points;
    let mut max_vol = 0.0f64;
    for pt in &points[frame.vis_start..frame.vis_end] {
        max_vol = max_vol.max(pt.volume);
    }
    let ceiling = if max_vol > 1e-12 { max_vol * 1.1 } else { 1.0 };
    let mid_y = draw.y + draw.height * 0.5;
    push_horizontal_grid(&mut out.content, draw, &[mid_y], frame.grid_color, true);

    let baseline = draw.y + draw.height;
    let mut bars = Vec::with_capacity(frame.vis_end - frame.vis_start);
    for (offset, pt) in points[frame.vis_start..frame.vis_end].iter().enumerate() {
        let idx = frame.vis_start + offset;
        let cx = frame
            .input
            .viewport
            .index_to_x(idx, frame.count, frame.width);
        if cx + frame.input.viewport.candle_width < 0.0
            || cx - frame.input.viewport.candle_width > frame.width
        {
            continue;
        }
        let col = frame
            .input
            .theme
            .market_color(pt.is_up())
            .with_opacity(0.42);
        let top_y = draw.value_to_y(pt.volume, 0.0, ceiling);
        bars.push(BarInstance::volume_bar(
            cx,
            frame.input.viewport.candle_width,
            top_y,
            baseline,
            col,
        ));
    }
    out.content.push_bars(bars);

    try_push_y_label(
        &mut out.y_labels,
        placed_y,
        draw.y + 4.0,
        frame.height,
        format_compact_volume(max_vol),
        None,
        frame.input.theme.palette.text_muted,
    );
    let vol_val = points.get(frame.readout_idx).map_or(0.0, |pt| pt.volume);
    try_push_legend(
        &mut out.band_legends,
        band,
        frame.height,
        format_smolstr!("VOL {}", format_compact_volume(vol_val)),
        frame.input.theme.palette.text_secondary,
    );
}

fn render_macd_subplot(
    out: &mut ChartRenderOutput,
    placed_y: &mut Vec<f32>,
    frame: &FrameContext<'_>,
    band: PlotRect,
) {
    let Some(macd) = &frame.input.indicators.macd else {
        return;
    };
    let draw = inset_band(band);
    let cfg = frame.input.indicator_config.macd;
    let mut max_abs = 0.0f64;
    for i in frame.vis_start..frame.vis_end {
        if let Some(v) = macd.hist[i] {
            max_abs = max_abs.max(v.abs());
        }
        if cfg.dif
            && let Some(v) = macd.dif[i]
        {
            max_abs = max_abs.max(v.abs());
        }
        if cfg.dea
            && let Some(v) = macd.dea[i]
        {
            max_abs = max_abs.max(v.abs());
        }
    }
    let bound = if max_abs > 1e-12 { max_abs * 1.15 } else { 1.0 };
    let axis = AxisBand {
        outer: band,
        draw,
        y_min: -bound,
        y_max: bound,
    };
    let y_zero = draw.value_to_y(0.0, axis.y_min, axis.y_max);
    push_horizontal_grid(&mut out.content, draw, &[y_zero], frame.grid_color, true);

    let bar_w = (frame.input.viewport.candle_width * 0.65).max(1.5);
    let mut bars = Vec::with_capacity(frame.vis_end - frame.vis_start);
    for i in frame.vis_start..frame.vis_end {
        if let Some(h_val) = macd.hist[i] {
            let cx = frame.input.viewport.index_to_x(i, frame.count, frame.width);
            if cx + bar_w < 0.0 || cx - bar_w > frame.width {
                continue;
            }
            let y_val = draw.value_to_y(h_val, axis.y_min, axis.y_max);
            let col = frame
                .input
                .theme
                .market_color(h_val >= 0.0)
                .with_opacity(0.58);
            bars.push(BarInstance::volume_bar(cx, bar_w, y_val, y_zero, col));
        }
    }
    out.content.push_bars(bars);

    if cfg.dif {
        push_optional_series(
            &mut out.content,
            frame,
            &axis,
            &macd.dif,
            SeriesStroke {
                color: frame.input.theme.series_color(0),
                width: 1.3,
                glow: None,
            },
        );
    }
    if cfg.dea {
        push_optional_series(
            &mut out.content,
            frame,
            &axis,
            &macd.dea,
            SeriesStroke {
                color: frame.input.theme.series_color(1),
                width: 1.3,
                glow: None,
            },
        );
    }

    try_push_y_label(
        &mut out.y_labels,
        placed_y,
        draw.y + 4.0,
        frame.height,
        format_oscillator_value(bound),
        None,
        frame.input.theme.palette.text_muted,
    );
    try_push_y_label(
        &mut out.y_labels,
        placed_y,
        y_zero,
        frame.height,
        SmolStr::new_static("0"),
        None,
        frame.input.theme.palette.text_muted,
    );

    let legend = if frame.width >= 260.0 {
        let d = macd
            .dif
            .get(frame.readout_idx)
            .and_then(|v| *v)
            .map_or_else(|| SmolStr::new_static("--"), format_oscillator_value);
        let e = macd
            .dea
            .get(frame.readout_idx)
            .and_then(|v| *v)
            .map_or_else(|| SmolStr::new_static("--"), format_oscillator_value);
        format_smolstr!(
            "MACD({},{},{}) DIF {} DEA {}",
            cfg.short_period,
            cfg.long_period,
            cfg.signal_period,
            d,
            e
        )
    } else {
        format_smolstr!(
            "MACD({},{},{})",
            cfg.short_period,
            cfg.long_period,
            cfg.signal_period
        )
    };
    try_push_legend(
        &mut out.band_legends,
        band,
        frame.height,
        legend,
        frame.input.theme.palette.text_secondary,
    );
}

fn render_rsi_subplot(
    out: &mut ChartRenderOutput,
    placed_y: &mut Vec<f32>,
    frame: &FrameContext<'_>,
    band: PlotRect,
) {
    let draw = inset_band(band);
    let axis = AxisBand {
        outer: band,
        draw,
        y_min: 0.0,
        y_max: 100.0,
    };
    let y70 = draw.value_to_y(70.0, axis.y_min, axis.y_max);
    let y30 = draw.value_to_y(30.0, axis.y_min, axis.y_max);
    push_horizontal_grid(&mut out.content, draw, &[y70, y30], frame.grid_color, true);

    for series in &frame.input.indicators.rsi {
        push_optional_series(
            &mut out.content,
            frame,
            &axis,
            &series.values,
            SeriesStroke {
                color: frame
                    .input
                    .theme
                    .series_color(usize::from(series.color_index)),
                width: 1.3,
                glow: None,
            },
        );
    }

    try_push_y_label(
        &mut out.y_labels,
        placed_y,
        y70,
        frame.height,
        SmolStr::new_static("70"),
        None,
        frame.input.theme.palette.text_muted,
    );
    try_push_y_label(
        &mut out.y_labels,
        placed_y,
        y30,
        frame.height,
        SmolStr::new_static("30"),
        None,
        frame.input.theme.palette.text_muted,
    );

    let mut legend = smol_str::SmolStrBuilder::new();
    legend.push_str("RSI");
    let max_items = if frame.width >= 260.0 { 3 } else { 1 };
    for series in frame.input.indicators.rsi.iter().take(max_items) {
        if let Some(val) = series.values.get(frame.readout_idx).and_then(|v| *v) {
            let _ = write!(legend, " ({}): {val:.1}", series.period);
        } else {
            let _ = write!(legend, " ({})", series.period);
        }
    }
    try_push_legend(
        &mut out.band_legends,
        band,
        frame.height,
        legend.finish(),
        frame.input.theme.palette.text_secondary,
    );
}

fn render_kdj_subplot(
    out: &mut ChartRenderOutput,
    placed_y: &mut Vec<f32>,
    frame: &FrameContext<'_>,
    band: PlotRect,
) {
    let Some(kdj) = &frame.input.indicators.kdj else {
        return;
    };
    let draw = inset_band(band);
    let cfg = frame.input.indicator_config.kdj;
    let mut y_min = 0.0f64;
    let mut y_max = 100.0f64;
    if cfg.j {
        for v in &kdj.j[frame.vis_start..frame.vis_end] {
            if let Some(val) = v
                && val.is_finite()
            {
                y_min = y_min.min(val.clamp(-40.0, 0.0));
                y_max = y_max.max(val.clamp(100.0, 140.0));
            }
        }
    }
    let axis = AxisBand {
        outer: band,
        draw,
        y_min,
        y_max,
    };
    let y80 = draw.value_to_y(80.0, y_min, y_max);
    let y20 = draw.value_to_y(20.0, y_min, y_max);
    push_horizontal_grid(&mut out.content, draw, &[y80, y20], frame.grid_color, true);

    if cfg.k {
        push_optional_series(
            &mut out.content,
            frame,
            &axis,
            &kdj.k,
            SeriesStroke {
                color: frame.input.theme.series_color(0),
                width: 1.3,
                glow: None,
            },
        );
    }
    if cfg.d {
        push_optional_series(
            &mut out.content,
            frame,
            &axis,
            &kdj.d,
            SeriesStroke {
                color: frame.input.theme.series_color(1),
                width: 1.3,
                glow: None,
            },
        );
    }
    if cfg.j {
        push_optional_series(
            &mut out.content,
            frame,
            &axis,
            &kdj.j,
            SeriesStroke {
                color: frame.input.theme.series_color(2),
                width: 1.3,
                glow: None,
            },
        );
    }

    try_push_y_label(
        &mut out.y_labels,
        placed_y,
        y80,
        frame.height,
        SmolStr::new_static("80"),
        None,
        frame.input.theme.palette.text_muted,
    );
    try_push_y_label(
        &mut out.y_labels,
        placed_y,
        y20,
        frame.height,
        SmolStr::new_static("20"),
        None,
        frame.input.theme.palette.text_muted,
    );

    let legend = if frame.width >= 260.0 {
        let k = kdj
            .k
            .get(frame.readout_idx)
            .and_then(|v| *v)
            .map_or_else(|| SmolStr::new_static("--"), |v| format_smolstr!("{v:.1}"));
        let d = kdj
            .d
            .get(frame.readout_idx)
            .and_then(|v| *v)
            .map_or_else(|| SmolStr::new_static("--"), |v| format_smolstr!("{v:.1}"));
        let j = kdj
            .j
            .get(frame.readout_idx)
            .and_then(|v| *v)
            .map_or_else(|| SmolStr::new_static("--"), |v| format_smolstr!("{v:.1}"));
        format_smolstr!(
            "KDJ({},{},{}) K {k} D {d} J {j}",
            cfg.period,
            cfg.smoothing_1,
            cfg.smoothing_2
        )
    } else {
        format_smolstr!(
            "KDJ({},{},{})",
            cfg.period,
            cfg.smoothing_1,
            cfg.smoothing_2
        )
    };
    try_push_legend(
        &mut out.band_legends,
        band,
        frame.height,
        legend,
        frame.input.theme.palette.text_secondary,
    );
}

fn build_main_legend(
    indicators: &ComputedIndicators,
    readout_idx: usize,
    price_decimals: usize,
    plot_w: f32,
) -> Option<SmolStr> {
    let mut builder = smol_str::SmolStrBuilder::new();
    let max_items = if plot_w >= 480.0 {
        4
    } else if plot_w >= 280.0 {
        2
    } else {
        1
    };
    let mut emitted = 0usize;
    for (prefix, series) in indicators
        .ma
        .iter()
        .map(|s| ("MA", s))
        .chain(indicators.ema.iter().map(|s| ("EMA", s)))
    {
        if emitted >= max_items {
            break;
        }
        if emitted > 0 {
            builder.push_str("  ");
        }
        if let Some(v) = series.values.get(readout_idx).and_then(|v| *v) {
            let formatted = format_price(v, price_decimals);
            let _ = write!(builder, "{prefix}{} {formatted}", series.period);
        } else {
            let _ = write!(builder, "{prefix}{}", series.period);
        }
        emitted += 1;
    }
    if emitted == 0 {
        None
    } else {
        Some(builder.finish())
    }
}

fn try_push_y_label(
    labels: &mut Vec<YAxisLabel>,
    placed_y: &mut Vec<f32>,
    y: f32,
    plot_h: f32,
    text: SmolStr,
    highlight_bg: Option<Color>,
    fg: Color,
) {
    if !y.is_finite() || y < 8.0 || y > plot_h - 9.0 {
        return;
    }
    if placed_y.iter().any(|&py| (py - y).abs() < MIN_Y_LABEL_GAP) {
        return;
    }
    placed_y.push(y);
    labels.push(YAxisLabel {
        y,
        text,
        highlight_bg,
        fg,
    });
}

fn try_push_legend(
    legends: &mut Vec<BandLegend>,
    band: PlotRect,
    plot_h: f32,
    text: SmolStr,
    color: Color,
) {
    let y = band.y + 2.0;
    if band.height < 26.0 || y + 14.0 > plot_h {
        return;
    }
    if legends
        .last()
        .is_some_and(|prev| (y - prev.y).abs() < MIN_Y_LABEL_GAP)
    {
        return;
    }
    legends.push(BandLegend { y, text, color });
}

fn build_x_axis_labels(frame: &FrameContext<'_>) -> Vec<XAxisLabel> {
    let mut out = Vec::new();
    let step_px = frame.input.viewport.step_px().max(1.0);
    let stride = (98.0 / step_px).ceil().max(1.0) as usize;
    let mut last_right = -1000.0f32;
    let mut prev_day = None;

    let mut idx = frame.vis_start;
    while idx < frame.vis_end {
        let cx = frame
            .input
            .viewport
            .index_to_x(idx, frame.count, frame.width);
        if cx >= 20.0 && cx <= frame.width - 20.0 {
            let (label, next_day) = format_axis_tick(
                frame.input.points[idx].timestamp,
                frame.input.timeframe,
                frame.input.time_zone,
                prev_day,
            );
            let est_w = (label.len() as f32 * 6.8).max(40.0);
            let left_x = (cx - est_w * 0.5).clamp(2.0, (frame.width - est_w - 2.0).max(2.0));
            if left_x >= last_right + 16.0 && left_x + est_w <= frame.width - 2.0 {
                out.push(XAxisLabel {
                    x: left_x,
                    text: label,
                });
                last_right = left_x + est_w;
                prev_day = next_day;
            }
        }
        idx = idx.saturating_add(stride);
    }
    out
}

fn format_oscillator_value(value: f64) -> SmolStr {
    let abs = value.abs();
    if abs >= 100.0 {
        format_smolstr!("{value:.1}")
    } else if abs >= 1.0 {
        format_smolstr!("{value:.2}")
    } else {
        format_smolstr!("{value:.4}")
    }
}
