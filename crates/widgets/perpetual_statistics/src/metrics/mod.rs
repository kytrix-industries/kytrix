pub mod long_short_ratio;
pub mod open_interest;
pub mod taker_volume;

use data_core::Decimal;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    chart::{BarInstance, ChartContent, ColoredVertex, DiscInstance, PolylineLayer},
    color::Color,
    finance::plot_frame::{NiceScale, PlotRect, compute_nice_scale},
    math::{LogicalPoint, px},
    theme::Theme,
};
use widget::prelude::LanguageState;

use crate::{
    config::{OpenInterestUnit, RatioViewMode, TakerVolumeViewMode},
    model::{
        AlignedPriceSeries, ListingMeta, MetricKind, QuantityUnitLabel, StatisticsStore,
        format_axis_time, format_price_f64,
    },
    viewport::{StatsViewport, StatsXProjection, VisibleRange},
};

pub const MAX_HUD_TOKENS: usize = 10;
pub const HUD_TOP_CLEARANCE_PX: f32 = 24.0;
pub const PLOT_PAD_X: f32 = 8.0;
pub const PLOT_PAD_BOTTOM: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricMode {
    OpenInterest(OpenInterestUnit),
    Ratio(RatioViewMode),
    TakerVolume(TakerVolumeViewMode),
}

#[derive(Clone, Debug, Default)]
pub struct SceneScratch {
    pub points_a: Vec<LogicalPoint>,
    pub points_b: Vec<LogicalPoint>,
    pub price_points: Vec<LogicalPoint>,
    pub bars: Vec<BarInstance>,
    pub discs: Vec<DiscInstance>,
    pub vertices: Vec<ColoredVertex>,
    pub indices: Vec<u32>,
    pub grid_ys: Vec<f32>,
}

impl SceneScratch {
    pub fn clear(&mut self) {
        self.points_a.clear();
        self.points_b.clear();
        self.price_points.clear();
        self.bars.clear();
        self.discs.clear();
        self.vertices.clear();
        self.indices.clear();
        self.grid_ys.clear();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AxisTick {
    pub y: f32,
    pub label: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XTick {
    pub x: f32,
    pub label: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HudToken {
    pub swatch: Option<Color>,
    pub label: SmolStr,
    pub value: SmolStr,
    pub color: Color,
}

impl Default for HudToken {
    fn default() -> Self {
        Self {
            swatch: None,
            label: SmolStr::new_static(""),
            value: SmolStr::new_static(""),
            color: Color::TRANSPARENT,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HudSnapshot {
    pub tokens: [HudToken; MAX_HUD_TOKENS],
    pub len: usize,
    pub time_label: SmolStr,
    pub has_time: bool,
}

impl Default for HudSnapshot {
    fn default() -> Self {
        Self {
            tokens: std::array::from_fn(|_| HudToken::default()),
            len: 0,
            time_label: SmolStr::new_static(""),
            has_time: false,
        }
    }
}

impl HudSnapshot {
    pub fn push(&mut self, token: HudToken) {
        if self.len < MAX_HUD_TOKENS {
            self.tokens[self.len] = token;
            self.len += 1;
        }
    }

    pub fn as_slice(&self) -> &[HudToken] {
        &self.tokens[..self.len]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct YAxisGeometry {
    pub scale: NiceScale,
    pub ticks: Vec<AxisTick>,
    pub accent_color: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MetricAux {
    Empty,
    OpenInterest {
        unit: OpenInterestUnit,
        delta_max_abs: f64,
        range_change_pct: Option<f64>,
    },
    LongShortRatio {
        mode: RatioViewMode,
        visible_mean: Option<f64>,
        visible_high: Option<f64>,
        visible_low: Option<f64>,
    },
    TakerVolume {
        mode: TakerVolumeViewMode,
        delta_max_abs: f64,
    },
}

#[derive(Clone, Debug)]
pub struct BuiltBaseScene {
    pub content: ChartContent,
    pub left_axis: Option<YAxisGeometry>,
    pub right_axis: YAxisGeometry,
    pub x_ticks: Vec<XTick>,
    pub latest_right_badge: Option<(f32, SmolStr, Color)>,
    pub rest_hud: HudSnapshot,
    pub proj: StatsXProjection,
    pub visible: VisibleRange,
    pub plot: PlotRect,
    pub effective_show_price: bool,
    pub aux: MetricAux,
}

#[derive(Clone, Debug)]
pub struct HoverFrameData {
    pub hovered_index: usize,
    pub snapped_x: f32,
    pub crosshair_y: f32,
    pub hover_content: ChartContent,
    pub left_pill: Option<(f32, SmolStr, Color)>,
    pub right_pill: (f32, SmolStr, Color),
    pub x_pill: (f32, SmolStr),
    pub hud: HudSnapshot,
}

pub struct BaseSceneInput<'a> {
    pub metric: MetricKind,
    pub mode: MetricMode,
    pub store: &'a StatisticsStore,
    pub prices: Option<&'a AlignedPriceSeries>,
    pub meta: Option<&'a ListingMeta>,
    pub viewport: &'a StatsViewport,
    pub show_price_overlay: bool,
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub time_zone: UtcOffset,
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
}

pub struct HoverEvalInput<'a> {
    pub metric: MetricKind,
    pub mode: MetricMode,
    pub store: &'a StatisticsStore,
    pub prices: Option<&'a AlignedPriceSeries>,
    pub meta: Option<&'a ListingMeta>,
    pub base: &'a BuiltBaseScene,
    pub local_x: f32,
    pub local_y: f32,
    pub time_zone: UtcOffset,
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
}

pub fn make_plot_rect(canvas_w: f32, canvas_h: f32) -> PlotRect {
    let w = (canvas_w - PLOT_PAD_X * 2.0).max(20.0);
    let h = (canvas_h - HUD_TOP_CLEARANCE_PX - PLOT_PAD_BOTTOM).max(20.0);
    PlotRect::new(PLOT_PAD_X, HUD_TOP_CLEARANCE_PX, w, h)
}

pub fn value_to_y_band(value: f64, min: f64, max: f64, top: f32, bottom: f32) -> f32 {
    let height = (bottom - top).max(1.0);
    if !(value.is_finite() && min.is_finite() && max.is_finite()) {
        return bottom;
    }
    let (lo, hi) = (min.min(max), min.max(max));
    let norm = ((value - lo) / (hi - lo).max(1e-12)).clamp(0.0, 1.0) as f32;
    top + (1.0 - norm) * height
}

pub fn y_to_value_band(y: f32, min: f64, max: f64, top: f32, bottom: f32) -> f64 {
    let height = f64::from((bottom - top).max(1.0));
    let (lo, hi) = (min.min(max), min.max(max));
    let norm = (1.0 - (f64::from(y - top) / height)).clamp(0.0, 1.0);
    lo + norm * (hi - lo)
}

pub fn compute_padded_scale(
    min_v: f64,
    max_v: f64,
    clamp_non_negative: bool,
    max_ticks: usize,
) -> NiceScale {
    if !min_v.is_finite() || !max_v.is_finite() {
        return compute_nice_scale(0.0, 1.0, max_ticks);
    }
    let lo_raw = min_v.min(max_v);
    let hi_raw = min_v.max(max_v);
    let span = (hi_raw - lo_raw).abs();
    let pad = if span < 1e-12 {
        if lo_raw.abs() < 1e-12 {
            1.0
        } else {
            lo_raw.abs() * 0.05
        }
    } else {
        span * 0.06
    };
    let lo = if clamp_non_negative {
        (lo_raw - pad).max(0.0)
    } else {
        lo_raw - pad
    };
    let hi = hi_raw + pad;
    compute_nice_scale(lo, hi, max_ticks)
}

pub fn scale_ticks(
    scale: &NiceScale,
    top: f32,
    bottom: f32,
    fmt: impl Fn(f64, f64) -> SmolStr,
) -> Vec<AxisTick> {
    scale
        .ticks
        .iter()
        .rev()
        .take(8)
        .map(|&v| AxisTick {
            y: value_to_y_band(v, scale.min, scale.max, top, bottom),
            label: fmt(v, scale.step),
        })
        .collect()
}

pub fn push_horizontal_line(
    content: &mut ChartContent,
    left_x: f32,
    right_x: f32,
    y: f32,
    color: Color,
    dash: Option<(f32, f32)>,
) {
    let mut line = PolylineLayer::new(
        vec![
            LogicalPoint::new(px(left_x), px(y)),
            LogicalPoint::new(px(right_x), px(y)),
        ],
        px(1.0),
        color,
    );
    if let Some((d, g)) = dash {
        line = line.with_dash(d, g);
    }
    content.push_polyline(line);
}

pub fn unit_text(meta: Option<&ListingMeta>, lang: &LanguageState) -> (SmolStr, SmolStr) {
    let Some(meta) = meta else {
        return (SmolStr::new_static(""), SmolStr::new_static(""));
    };
    let base = match &meta.base_unit {
        QuantityUnitLabel::Asset(code) => code.clone(),
        QuantityUnitLabel::Contracts => lang.text("widget.perpetual_statistics.contracts_unit"),
        QuantityUnitLabel::OutcomeTokens => {
            lang.text("widget.perpetual_statistics.outcome_tokens_unit")
        }
    };
    (base, meta.quote_label.clone())
}

pub fn has_finite_visible_prices(
    prices: Option<&AlignedPriceSeries>,
    visible: VisibleRange,
) -> bool {
    let Some(prices) = prices else {
        return false;
    };
    let start = visible.start.min(prices.closes.len());
    let end = visible.end.clamp(start, prices.closes.len());
    prices.closes[start..end].iter().any(|v| v.is_finite())
}

pub fn compute_x_ticks(
    timestamps: &[i64],
    proj: &StatsXProjection,
    visible: VisibleRange,
    time_zone: UtcOffset,
) -> Vec<XTick> {
    if timestamps.is_empty()
        || visible.end <= visible.start
        || !proj.plot_width.is_finite()
        || proj.plot_width <= 1.0
    {
        return Vec::new();
    }
    let start = visible.start.min(timestamps.len());
    let end = visible.end.clamp(start, timestamps.len());
    if end <= start {
        return Vec::new();
    }

    let left_edge = proj.plot_left as f32 - 0.5;
    let right_edge = (proj.plot_left + proj.plot_width) as f32 + 0.5;

    let mut first_in = None;
    let mut last_in = None;
    for i in start..end {
        let x = proj.index_to_x(i);
        if x >= left_edge && x <= right_edge {
            if first_in.is_none() {
                first_in = Some(i);
            }
            last_in = Some(i);
        }
    }
    let (Some(first_idx), Some(last_idx)) = (first_in, last_in) else {
        return Vec::new();
    };
    let in_count = last_idx - first_idx + 1;
    let min_gap_px = 88.0f32;
    let max_labels = ((proj.plot_width as f32 / min_gap_px).floor() as usize).clamp(1, 12);

    let mut out = Vec::with_capacity(max_labels);
    let mut prev_x = f32::NEG_INFINITY;
    let mut prev_idx = None;

    if in_count <= max_labels {
        for (offset, &ts) in timestamps[first_idx..=last_idx].iter().enumerate() {
            let idx = first_idx + offset;
            let x = proj.index_to_x(idx);
            if x - prev_x >= min_gap_px {
                prev_x = x;
                out.push(XTick {
                    x,
                    label: format_axis_time(ts, time_zone),
                });
            }
        }
    } else if max_labels == 1 {
        let x = proj.index_to_x(first_idx);
        out.push(XTick {
            x,
            label: format_axis_time(timestamps[first_idx], time_zone),
        });
    } else {
        for slot in 0..max_labels {
            let idx = first_idx + (slot * (in_count - 1)) / (max_labels - 1);
            if prev_idx == Some(idx) {
                continue;
            }
            prev_idx = Some(idx);
            let x = proj.index_to_x(idx);
            if x - prev_x >= min_gap_px {
                prev_x = x;
                out.push(XTick {
                    x,
                    label: format_axis_time(timestamps[idx], time_zone),
                });
                if out.len() >= 12 {
                    break;
                }
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub fn push_price_overlay_layer(
    content: &mut ChartContent,
    prices: &AlignedPriceSeries,
    proj: &StatsXProjection,
    visible: VisibleRange,
    draw_top: f32,
    draw_bottom: f32,
    price_tick: Option<Decimal>,
    theme: &Theme,
    scratch: &mut SceneScratch,
) -> Option<YAxisGeometry> {
    let start = visible.start.min(prices.closes.len());
    let end = visible.end.clamp(start, prices.closes.len());
    if end <= start {
        return None;
    }

    let mut min_p = f64::INFINITY;
    let mut max_p = f64::NEG_INFINITY;
    let mut count = 0usize;
    for &v in &prices.closes[start..end] {
        if v.is_finite() {
            min_p = min_p.min(v);
            max_p = max_p.max(v);
            count += 1;
        }
    }
    if count == 0 || !min_p.is_finite() || !max_p.is_finite() {
        return None;
    }

    let span = (max_p - min_p).abs();
    let pad = if span < 1e-12 {
        (min_p.abs() * 0.02).max(1e-9)
    } else {
        span * 0.06
    };
    let scale = compute_nice_scale((min_p - pad).max(0.0), max_p + pad, 5);
    let col_price = theme.palette.chart_series[1];

    scratch.price_points.clear();
    for i in start..end {
        if let Some(p) = prices.price_at(i) {
            let x = proj.index_to_x(i);
            let y = value_to_y_band(p, scale.min, scale.max, draw_top, draw_bottom);
            scratch.price_points.push(LogicalPoint::new(px(x), px(y)));
        } else {
            flush_price_segment(content, &mut scratch.price_points, col_price);
        }
    }
    flush_price_segment(content, &mut scratch.price_points, col_price);

    let ticks = scale_ticks(&scale, draw_top, draw_bottom, |v, _| {
        format_price_f64(v, price_tick)
    });
    Some(YAxisGeometry {
        scale,
        ticks,
        accent_color: col_price,
    })
}

fn flush_price_segment(content: &mut ChartContent, pts: &mut Vec<LogicalPoint>, col_price: Color) {
    if pts.len() >= 2 {
        content.push_polyline(PolylineLayer::new(pts.clone(), px(1.75), col_price));
    } else if pts.len() == 1 {
        content.push_discs(vec![DiscInstance::new(pts[0], 2.0, col_price)]);
    }
    pts.clear();
}

pub fn build_base_scene(input: BaseSceneInput<'_>, scratch: &mut SceneScratch) -> BuiltBaseScene {
    scratch.clear();
    let plot = make_plot_rect(input.canvas_w, input.canvas_h);
    let len = input.store.len();
    let proj = input.viewport.x_projection(len, plot.x, plot.width);
    let visible = proj.visible_range(len);

    if len == 0 || visible.end <= visible.start {
        return empty_base_scene(plot, proj, visible, input.theme);
    }

    match (input.store, input.mode) {
        (StatisticsStore::OpenInterest(oi), MetricMode::OpenInterest(unit)) => {
            open_interest::build_scene(oi, unit, &input, plot, proj, visible, scratch)
        }
        (StatisticsStore::LongShortRatio(ls), MetricMode::Ratio(mode)) => {
            long_short_ratio::build_scene(ls, mode, &input, plot, proj, visible, scratch)
        }
        (StatisticsStore::TakerVolume(tv), MetricMode::TakerVolume(mode)) => {
            taker_volume::build_scene(tv, mode, &input, plot, proj, visible, scratch)
        }
        _ => empty_base_scene(plot, proj, visible, input.theme),
    }
}

pub fn evaluate_hover(
    input: HoverEvalInput<'_>,
    scratch: &mut SceneScratch,
) -> Option<HoverFrameData> {
    scratch.clear();
    let len = input.store.len();
    if len == 0 || input.base.visible.end <= input.base.visible.start || !input.local_y.is_finite()
    {
        return None;
    }
    let hovered_index = input.base.proj.x_to_index(input.local_x, len)?;
    let snapped_x = input.base.proj.index_to_x(hovered_index);
    let plot = input.base.plot;
    let crosshair_y = input.local_y.clamp(plot.y, plot.y + plot.height);

    match (input.store, input.mode, input.base.aux) {
        (
            StatisticsStore::OpenInterest(oi),
            MetricMode::OpenInterest(_),
            MetricAux::OpenInterest {
                unit,
                delta_max_abs,
                range_change_pct,
            },
        ) => Some(open_interest::evaluate_hover(
            oi,
            unit,
            delta_max_abs,
            range_change_pct,
            hovered_index,
            snapped_x,
            crosshair_y,
            &input,
        )),
        (
            StatisticsStore::LongShortRatio(ls),
            MetricMode::Ratio(_),
            MetricAux::LongShortRatio {
                mode,
                visible_mean,
                visible_high,
                visible_low,
            },
        ) => Some(long_short_ratio::evaluate_hover(
            ls,
            mode,
            visible_mean,
            visible_high,
            visible_low,
            hovered_index,
            snapped_x,
            crosshair_y,
            &input,
        )),
        (
            StatisticsStore::TakerVolume(tv),
            MetricMode::TakerVolume(_),
            MetricAux::TakerVolume { mode, .. },
        ) => Some(taker_volume::evaluate_hover(
            tv,
            mode,
            hovered_index,
            snapped_x,
            crosshair_y,
            &input,
        )),
        _ => None,
    }
}

fn empty_base_scene(
    plot: PlotRect,
    proj: StatsXProjection,
    visible: VisibleRange,
    theme: &Theme,
) -> BuiltBaseScene {
    BuiltBaseScene {
        content: ChartContent::new(),
        left_axis: None,
        right_axis: YAxisGeometry {
            scale: compute_nice_scale(0.0, 1.0, 5),
            ticks: Vec::new(),
            accent_color: theme.palette.text_secondary,
        },
        x_ticks: Vec::new(),
        latest_right_badge: None,
        rest_hud: HudSnapshot::default(),
        proj,
        visible,
        plot,
        effective_show_price: false,
        aux: MetricAux::Empty,
    }
}
