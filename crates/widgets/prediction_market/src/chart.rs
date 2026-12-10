use data_core::Decimal;
use market_model::PredictionRange;
use smol_str::{SmolStr, format_smolstr};
use time::{OffsetDateTime, UtcOffset};
use ui_core::{
    chart::{ChartContent, ChartLayer, DiscInstance, PolylineLayer},
    color::Color,
    math::{LogicalPoint, px},
};
use ui_kit::{
    finance::{PlotRect, PlotTooltipLine, push_horizontal_grid, push_vertical_crosshair},
    theme::{Appearance, Theme},
};
use widget::services::LanguageState;

use crate::model::{PredictionMarketSnapshot, truncate_chars};

const SINGLE_SAMPLE_PADDING_MS: i64 = 30 * 60 * 1_000;
const DAY_MILLIS: i64 = 86_400_000;
const MONTH_YEAR_SPAN_MS: i64 = 550 * DAY_MILLIS;
const FUTURE_DIM_ALPHA: f32 = 0.24;
const PLOT_LEFT_PAD: f32 = 10.0;
const PLOT_RIGHT_GUTTER: f32 = 46.0;
const PLOT_TOP_PAD: f32 = 12.0;
const PLOT_BOTTOM_BAND: f32 = 24.0;
const SERIES_EDGE_INSET: f32 = 3.0;
const MAX_TOOLTIP_LINES: usize = 6;

const MONTH_KEYS: [&str; 12] = [
    "widget.prediction_market.month.january",
    "widget.prediction_market.month.february",
    "widget.prediction_market.month.march",
    "widget.prediction_market.month.april",
    "widget.prediction_market.month.may",
    "widget.prediction_market.month.june",
    "widget.prediction_market.month.july",
    "widget.prediction_market.month.august",
    "widget.prediction_market.month.september",
    "widget.prediction_market.month.october",
    "widget.prediction_market.month.november",
    "widget.prediction_market.month.december",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeDomain {
    pub start: i64,
    pub end: i64,
}

impl TimeDomain {
    pub const fn span(self) -> i64 {
        self.end.saturating_sub(self.start)
    }

    pub const fn contains(self, timestamp: i64) -> bool {
        timestamp >= self.start && timestamp <= self.end
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoveredSample {
    pub timestamp: i64,
    pub x: f32,
}

#[derive(Clone, Debug)]
pub struct YAxisTick {
    pub y: f32,
    pub label: SmolStr,
}

#[derive(Clone, Debug)]
pub struct XAxisTick {
    pub x: f32,
    pub label: SmolStr,
}

#[derive(Clone, Debug)]
pub struct HoverTooltipData {
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub title: SmolStr,
    pub lines: Vec<PlotTooltipLine>,
}

#[derive(Clone, Debug)]
pub struct BuiltProbabilityChart {
    pub plot: PlotRect,
    pub content: ChartContent,
    pub y_ticks: Vec<YAxisTick>,
    pub x_ticks: Vec<XAxisTick>,
    pub hovered: Option<HoveredSample>,
    pub tooltip: Option<HoverTooltipData>,
}

pub struct ProbabilityChartInput<'a> {
    pub snapshot: &'a PredictionMarketSnapshot,
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub pointer_local_x: Option<f32>,
    pub time_zone: UtcOffset,
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
}

pub fn fraction_to_percent(probability: Decimal) -> f64 {
    f64::try_from(probability).unwrap_or(0.0) * 100.0
}

pub fn series_color(theme: &Theme, index: usize) -> Color {
    let base = &theme.palette.chart_series;
    if index < base.len() {
        return base[index];
    }
    let extra_dark = [
        theme.palette.market_up,
        theme.palette.market_down,
        Color::hex(0xFB923C),
        Color::hex(0x38BDF8),
        Color::hex(0xC084FC),
        Color::hex(0xA3E635),
    ];
    let extra_light = [
        theme.palette.market_up,
        theme.palette.market_down,
        Color::hex(0xC2410C),
        Color::hex(0x0369A1),
        Color::hex(0x7E22CE),
        Color::hex(0x4D7C0F),
    ];
    let extra = match theme.config.appearance {
        Appearance::Dark => &extra_dark,
        Appearance::Light => &extra_light,
    };
    extra[(index - base.len()) % extra.len()]
}

pub fn make_plot_rect(canvas_w: f32, canvas_h: f32) -> PlotRect {
    let width = (canvas_w - PLOT_LEFT_PAD - PLOT_RIGHT_GUTTER).max(24.0);
    let height = (canvas_h - PLOT_TOP_PAD - PLOT_BOTTOM_BAND).max(24.0);
    PlotRect::new(PLOT_LEFT_PAD, PLOT_TOP_PAD, width, height)
}

pub fn build_probability_chart(input: ProbabilityChartInput<'_>) -> BuiltProbabilityChart {
    let plot = make_plot_rect(input.canvas_w, input.canvas_h);
    let mut content = ChartContent::new();

    let Some(domain) = compute_time_domain(input.snapshot) else {
        return BuiltProbabilityChart {
            plot,
            content,
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            hovered: None,
            tooltip: None,
        };
    };

    let samples_per_series: Vec<Vec<(i64, f64)>> = input
        .snapshot
        .series
        .iter()
        .map(|line| {
            line.points
                .iter()
                .map(|pt| (pt.timestamp.as_i64(), fraction_to_percent(pt.probability)))
                .collect()
        })
        .collect();

    let mut max_percent = 0.0_f64;
    for samples in &samples_per_series {
        max_percent = max_percent.max(visible_max_percent(samples, domain));
    }
    let y_max = compute_y_max(max_percent);
    let y_tick_values = compute_y_ticks(y_max, plot.height);

    let grid_ys: Vec<f32> = y_tick_values
        .iter()
        .map(|&v| y_for_percent(v, y_max, plot))
        .collect();
    push_horizontal_grid(
        &mut content,
        plot,
        &grid_ys,
        input.theme.palette.grid_line,
        true,
    );

    let hovered = input
        .pointer_local_x
        .and_then(|lx| resolve_hover(&samples_per_series, domain, plot, lx));

    let glow = input.theme.palette.glow;
    let mut endpoint_discs: Vec<DiscInstance> = Vec::with_capacity(input.snapshot.series.len());
    let mut hover_halo_discs: Vec<DiscInstance> = Vec::new();
    let mut hover_core_discs: Vec<DiscInstance> = Vec::new();

    for (series, samples) in input.snapshot.series.iter().zip(samples_per_series.iter()) {
        let color = series_color(input.theme, series.color_index);
        let screen_pts = decimate_series(samples, domain, y_max, plot);
        let step_pts = build_step_polyline(&screen_pts);

        if step_pts.len() >= 2 {
            match hovered {
                None => {
                    content.layers.push(ChartLayer::Polyline(
                        PolylineLayer::new(step_pts.clone(), px(1.8), color)
                            .with_glow(glow.line_width, glow.line_alpha),
                    ));
                }
                Some(h) => {
                    let (past, future) = split_step_polyline(&step_pts, h.x);
                    if future.len() >= 2 {
                        content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
                            future,
                            px(1.6),
                            color.with_opacity(FUTURE_DIM_ALPHA),
                        )));
                    }
                    if past.len() >= 2 {
                        content.layers.push(ChartLayer::Polyline(
                            PolylineLayer::new(past, px(1.9), color)
                                .with_glow(glow.line_width, glow.line_alpha),
                        ));
                    }
                }
            }
        }

        if let Some(&last) = screen_pts.last() {
            if hovered.is_some() {
                endpoint_discs.push(DiscInstance::new(
                    last,
                    3.2,
                    color.with_opacity(FUTURE_DIM_ALPHA),
                ));
            } else {
                endpoint_discs.push(
                    DiscInstance::new(last, 3.8, color)
                        .with_glow(glow.beacon_width, glow.beacon_alpha),
                );
            }
        }

        if let Some(h) = hovered
            && series_covers(samples, h.timestamp)
            && let Some(pct) = value_at(samples, h.timestamp)
        {
            let center = LogicalPoint::new(px(h.x), px(y_for_series(pct, y_max, plot)));
            hover_halo_discs.push(DiscInstance::new(center, 6.2, color.with_opacity(0.18)));
            hover_core_discs.push(
                DiscInstance::new(center, 3.6, color)
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
            );
        }
    }

    if !endpoint_discs.is_empty() {
        content.layers.push(ChartLayer::Discs(endpoint_discs));
    }

    let tooltip = hovered.map(|h| {
        push_vertical_crosshair(
            &mut content,
            plot,
            h.x,
            input.theme.palette.text_muted.with_opacity(0.72),
        );
        if !hover_halo_discs.is_empty() {
            content.layers.push(ChartLayer::Discs(hover_halo_discs));
        }
        if !hover_core_discs.is_empty() {
            content.layers.push(ChartLayer::Discs(hover_core_discs));
        }

        let mut entries: Vec<(f64, SmolStr, Color)> =
            Vec::with_capacity(input.snapshot.series.len());
        let mut y_sum = 0.0_f32;
        let mut y_count = 0_usize;
        for (series, samples) in input.snapshot.series.iter().zip(samples_per_series.iter()) {
            if !series_covers(samples, h.timestamp) {
                continue;
            }
            let Some(pct) = value_at(samples, h.timestamp) else {
                continue;
            };
            y_sum += y_for_series(pct, y_max, plot);
            y_count += 1;
            entries.push((
                pct,
                series.label.clone(),
                series_color(input.theme, series.color_index),
            ));
        }
        entries.sort_by(|a, b| b.0.total_cmp(&a.0));
        let lines: Vec<PlotTooltipLine> = entries
            .into_iter()
            .take(MAX_TOOLTIP_LINES)
            .map(|(pct, label, color)| PlotTooltipLine {
                label: truncate_chars(&label, 16),
                value: format_smolstr!("{pct:.1}%"),
                color,
            })
            .collect();
        let anchor_y = if y_count > 0 {
            y_sum / y_count as f32
        } else {
            plot.y + plot.height * 0.5
        };

        HoverTooltipData {
            anchor_x: h.x,
            anchor_y,
            title: format_hover_time(h.timestamp, input.time_zone, input.lang),
            lines,
        }
    });

    let y_ticks: Vec<YAxisTick> = y_tick_values
        .into_iter()
        .map(|val| YAxisTick {
            y: y_for_percent(val, y_max, plot),
            label: format_smolstr!("{val:.0}%"),
        })
        .collect();

    let x_ticks = build_x_ticks(domain, plot, input.time_zone, input.lang);

    BuiltProbabilityChart {
        plot,
        content,
        y_ticks,
        x_ticks,
        hovered,
        tooltip,
    }
}

pub fn compute_time_domain(snapshot: &PredictionMarketSnapshot) -> Option<TimeDomain> {
    let mut min_ts = i64::MAX;
    let mut max_ts = i64::MIN;
    for series in snapshot.series.iter() {
        if let Some(first) = series.points.first() {
            min_ts = min_ts.min(first.timestamp.as_i64());
        }
        if let Some(last) = series.points.last() {
            max_ts = max_ts.max(last.timestamp.as_i64());
        }
    }
    if min_ts > max_ts {
        return None;
    }
    let start = match range_span_millis(snapshot.range) {
        Some(span) => min_ts.max(max_ts.saturating_sub(span)),
        None => min_ts,
    };
    if start < max_ts {
        Some(TimeDomain { start, end: max_ts })
    } else {
        Some(TimeDomain {
            start: max_ts.saturating_sub(SINGLE_SAMPLE_PADDING_MS),
            end: max_ts.saturating_add(SINGLE_SAMPLE_PADDING_MS),
        })
    }
}

pub fn format_hover_time(timestamp: i64, zone: UtcOffset, lang: &LanguageState) -> SmolStr {
    let Some(datetime) = local_datetime(timestamp, zone) else {
        return SmolStr::new_static("");
    };
    lang.translate().format(
        "widget.prediction_market.date.hover",
        &[
            ("month", &month_name(datetime, lang)),
            ("day", &datetime.day()),
            ("time", &format_clock(datetime, lang)),
        ],
    )
}

const fn range_span_millis(range: PredictionRange) -> Option<i64> {
    match range {
        PredictionRange::Hour1 => Some(3_600_000),
        PredictionRange::Hour6 => Some(6 * 3_600_000),
        PredictionRange::Day1 => Some(DAY_MILLIS),
        PredictionRange::Week1 => Some(7 * DAY_MILLIS),
        PredictionRange::Month1 => Some(30 * DAY_MILLIS),
        PredictionRange::All => None,
    }
}

fn compute_y_max(max_percent: f64) -> f64 {
    let rounded = if max_percent.is_finite() {
        (max_percent / 5.0).ceil() * 5.0
    } else {
        0.0
    };
    rounded.clamp(10.0, 100.0)
}

fn compute_y_ticks(y_max: f64, plot_height: f32) -> Vec<f64> {
    let max_count = ((plot_height / 28.0).floor() as usize).clamp(2, 6);
    let raw_step = y_max / (max_count - 1).max(1) as f64;
    let step = if raw_step <= 5.0 {
        5.0
    } else if raw_step <= 10.0 {
        10.0
    } else if raw_step <= 20.0 {
        20.0
    } else if raw_step <= 25.0 {
        25.0
    } else {
        50.0
    };
    let mut ticks = Vec::with_capacity(max_count + 1);
    let mut v = 0.0;
    while v <= y_max + 1e-6 {
        ticks.push(v);
        v += step;
    }
    if ticks
        .last()
        .is_none_or(|&last| (y_max - last).abs() >= step * 0.65)
    {
        ticks.push(y_max);
    }
    ticks
}

fn x_for_time(domain: TimeDomain, plot: PlotRect, timestamp: i64) -> f32 {
    let span = domain.span();
    if span <= 0 {
        return plot.x + plot.width * 0.5;
    }
    let frac = ((timestamp as f64 - domain.start as f64) / span as f64).clamp(0.0, 1.0) as f32;
    plot.x + plot.width * frac
}

fn y_for_percent(percent: f64, y_max: f64, plot: PlotRect) -> f32 {
    let ratio = if y_max > 0.0 && percent.is_finite() {
        (percent / y_max).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    plot.y + plot.height - plot.height * ratio
}

fn y_for_series(percent: f64, y_max: f64, plot: PlotRect) -> f32 {
    let y = y_for_percent(percent, y_max, plot);
    if plot.height <= SERIES_EDGE_INSET * 2.0 {
        return y;
    }
    let top = plot.y + SERIES_EDGE_INSET;
    let bottom = plot.y + plot.height - SERIES_EDGE_INSET;
    let frac = (y - plot.y) / plot.height;
    top + (bottom - top) * frac
}

fn lead_index(samples: &[(i64, f64)], start: i64) -> Option<usize> {
    samples
        .partition_point(|(ts, _)| *ts <= start)
        .checked_sub(1)
}

fn visible_max_percent(samples: &[(i64, f64)], domain: TimeDomain) -> f64 {
    let lead = lead_index(samples, domain.start);
    samples
        .iter()
        .enumerate()
        .filter(|(idx, (ts, _))| Some(*idx) == lead || domain.contains(*ts))
        .map(|(_, (_, pct))| *pct)
        .filter(|pct| pct.is_finite())
        .fold(0.0, f64::max)
}

fn decimate_series(
    samples: &[(i64, f64)],
    domain: TimeDomain,
    y_max: f64,
    plot: PlotRect,
) -> Vec<LogicalPoint> {
    if samples.is_empty() || plot.width <= 0.0 || plot.height <= 0.0 {
        return Vec::new();
    }
    let lead = lead_index(samples, domain.start);
    let first_visible = lead.map_or(0, |idx| idx + 1);
    let mut columns: Vec<(i32, usize)> = Vec::new();
    let mut first_in_domain: Option<usize> = None;

    for (idx, &(ts, _)) in samples.iter().enumerate().skip(first_visible) {
        if !domain.contains(ts) {
            if ts > domain.end {
                break;
            }
            continue;
        }
        let x = x_for_time(domain, plot, ts);
        let col = (x - plot.x).floor() as i32;
        match columns.last_mut() {
            Some((last_col, last_idx)) if *last_col == col => *last_idx = idx,
            _ => columns.push((col, idx)),
        }
        first_in_domain.get_or_insert(idx);
    }

    let mut chosen: Vec<usize> = Vec::with_capacity(columns.len() + 2);
    if let Some(idx) = lead {
        chosen.push(idx);
    }
    if let Some(first) = first_in_domain
        && columns.first().map(|&(_, idx)| idx) != Some(first)
    {
        chosen.push(first);
    }
    chosen.extend(columns.iter().map(|&(_, idx)| idx));
    chosen.dedup();

    chosen
        .into_iter()
        .map(|idx| {
            let (ts, pct) = samples[idx];
            LogicalPoint::new(
                px(x_for_time(domain, plot, ts)),
                px(y_for_series(pct, y_max, plot)),
            )
        })
        .collect()
}

pub fn build_step_polyline(screen: &[LogicalPoint]) -> Vec<LogicalPoint> {
    let Some(&first) = screen.first() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(screen.len() * 2);
    out.push(first);
    for pair in screen.windows(2) {
        let from = pair[0];
        let to = pair[1];
        let corner = LogicalPoint::new(to.x, from.y);
        if out.last().copied() != Some(corner) {
            out.push(corner);
        }
        if out.last().copied() != Some(to) {
            out.push(to);
        }
    }
    out
}

pub fn split_step_polyline(
    step_pts: &[LogicalPoint],
    split_x: f32,
) -> (Vec<LogicalPoint>, Vec<LogicalPoint>) {
    let mut past = Vec::with_capacity(step_pts.len());
    let mut future = Vec::with_capacity(step_pts.len());
    if step_pts.is_empty() {
        return (past, future);
    }
    let eps = 0.01_f32;
    for pair in step_pts.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let ax = a.x.value();
        let bx = b.x.value();
        if bx <= split_x + eps {
            push_unique(&mut past, a);
            push_unique(&mut past, b);
        } else if ax >= split_x - eps {
            push_unique(&mut future, a);
            push_unique(&mut future, b);
        } else {
            let mid = LogicalPoint::new(px(split_x), a.y);
            push_unique(&mut past, a);
            push_unique(&mut past, mid);
            push_unique(&mut future, mid);
            push_unique(&mut future, b);
        }
    }
    (past, future)
}

fn push_unique(list: &mut Vec<LogicalPoint>, pt: LogicalPoint) {
    if list.last().copied() != Some(pt) {
        list.push(pt);
    }
}

fn resolve_hover(
    samples_per_series: &[Vec<(i64, f64)>],
    domain: TimeDomain,
    plot: PlotRect,
    local_x: f32,
) -> Option<HoveredSample> {
    if local_x < plot.x || local_x > plot.x + plot.width {
        return None;
    }
    let span = domain.span();
    if span <= 0 {
        return None;
    }
    let frac = ((local_x - plot.x) / plot.width.max(1.0)).clamp(0.0, 1.0) as f64;
    let target_ts = domain
        .start
        .saturating_add((span as f64 * frac).round() as i64);

    let mut all_ts: Vec<i64> = samples_per_series
        .iter()
        .flat_map(|samples| samples.iter().map(|(ts, _)| *ts))
        .filter(|ts| domain.contains(*ts))
        .collect();
    if all_ts.is_empty() {
        return None;
    }
    all_ts.sort_unstable();
    all_ts.dedup();

    let snapped = match all_ts.binary_search(&target_ts) {
        Ok(idx) => all_ts[idx],
        Err(idx) => {
            let before = idx.checked_sub(1).map(|i| all_ts[i]);
            let after = all_ts.get(idx).copied();
            match (before, after) {
                (Some(b), Some(a)) => {
                    if target_ts - b <= a - target_ts {
                        b
                    } else {
                        a
                    }
                }
                (Some(b), None) => b,
                (None, Some(a)) => a,
                (None, None) => return None,
            }
        }
    };
    Some(HoveredSample {
        timestamp: snapped,
        x: x_for_time(domain, plot, snapped),
    })
}

fn series_covers(samples: &[(i64, f64)], timestamp: i64) -> bool {
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return false;
    };
    timestamp >= first.0 && timestamp <= last.0
}

fn value_at(samples: &[(i64, f64)], timestamp: i64) -> Option<f64> {
    let first = samples.first()?;
    if timestamp < first.0 {
        return None;
    }
    let idx = samples.partition_point(|(ts, _)| *ts <= timestamp);
    idx.checked_sub(1).map(|i| samples[i].1)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TimeLabelKind {
    Clock,
    Day,
    Month,
    MonthYear,
}

fn build_x_ticks(
    domain: TimeDomain,
    plot: PlotRect,
    zone: UtcOffset,
    lang: &LanguageState,
) -> Vec<XAxisTick> {
    let span = domain.span();
    if span <= 0 || plot.width < 60.0 {
        return Vec::new();
    }
    let min_gap = 92.0_f32;
    let max_ticks = ((plot.width / min_gap).floor() as usize).clamp(2, 6);
    let label_kind = if span <= DAY_MILLIS {
        TimeLabelKind::Clock
    } else if span <= 45 * DAY_MILLIS {
        TimeLabelKind::Day
    } else if span <= MONTH_YEAR_SPAN_MS {
        TimeLabelKind::Month
    } else {
        TimeLabelKind::MonthYear
    };

    let mut out = Vec::with_capacity(max_ticks);
    let mut prev_x = f32::NEG_INFINITY;
    let mut prev_label = SmolStr::new_static("");

    for slot in 0..max_ticks {
        let frac = if max_ticks <= 1 {
            0.5
        } else {
            slot as f64 / (max_ticks - 1) as f64
        };
        let ts = domain
            .start
            .saturating_add((span as f64 * frac).round() as i64);
        let x = x_for_time(domain, plot, ts);
        if x - prev_x < min_gap {
            continue;
        }
        let label = format_axis_time(ts, label_kind, zone, lang);
        if label.is_empty() || label == prev_label {
            continue;
        }
        prev_x = x;
        prev_label = label.clone();
        out.push(XAxisTick { x, label });
    }
    out
}

fn format_axis_time(
    timestamp: i64,
    kind: TimeLabelKind,
    zone: UtcOffset,
    lang: &LanguageState,
) -> SmolStr {
    let Some(datetime) = local_datetime(timestamp, zone) else {
        return SmolStr::new_static("");
    };
    match kind {
        TimeLabelKind::Clock => format_clock(datetime, lang),
        TimeLabelKind::Day => lang.translate().format(
            "widget.prediction_market.date.day",
            &[
                ("month", &month_name(datetime, lang)),
                ("day", &datetime.day()),
            ],
        ),
        TimeLabelKind::Month => month_name(datetime, lang),
        TimeLabelKind::MonthYear => lang.translate().format(
            "widget.prediction_market.date.month_year",
            &[
                ("month", &month_name(datetime, lang)),
                ("year", &datetime.year()),
            ],
        ),
    }
}

fn format_clock(datetime: OffsetDateTime, lang: &LanguageState) -> SmolStr {
    let hour = datetime.hour();
    let hour12 = match hour {
        0 => 12,
        1..=11 => hour,
        12 => 12,
        _ => hour - 12,
    };
    let hour24 = format_smolstr!("{hour:02}");
    let minute = format_smolstr!("{:02}", datetime.minute());
    let meridiem = lang.text(if hour < 12 {
        "widget.prediction_market.date.am"
    } else {
        "widget.prediction_market.date.pm"
    });
    lang.translate().format(
        "widget.prediction_market.date.clock",
        &[
            ("hour12", &hour12),
            ("hour24", &hour24),
            ("minute", &minute),
            ("meridiem", &meridiem),
        ],
    )
}

fn month_name(datetime: OffsetDateTime, lang: &LanguageState) -> SmolStr {
    let idx = (datetime.month() as usize).saturating_sub(1).min(11);
    lang.text(MONTH_KEYS[idx])
}

fn local_datetime(timestamp: i64, zone: UtcOffset) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp) * 1_000_000)
        .ok()
        .map(|dt| dt.to_offset(zone))
}
