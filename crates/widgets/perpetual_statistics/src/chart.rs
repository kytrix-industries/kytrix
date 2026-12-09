use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui_core::{
    chart::{BarInstance, ChartContent, ChartLayer, ColoredMesh, DiscInstance, PolylineLayer},
    color::Color,
    math::{LogicalPoint, px},
};
use ui_kit::prelude::*;
use widget::prelude::LanguageState;

use crate::model::{
    ListingMeta, LongShortRatioPoint, MetricKind, OpenInterestPoint, QuantityUnitLabel,
    StatisticsSeries, TakerVolumePoint, format_axis_time, format_compact, format_price_value,
    format_quantity_value, format_ratio, format_share, format_tooltip_time, quantity_as_f64,
    ratio_as_f64, ratio_shares,
};

const PLOT_PAD_X: f32 = 10.0;
const PLOT_PAD_TOP: f32 = 12.0;
const PLOT_PAD_BOTTOM: f32 = 10.0;

#[derive(Clone, Debug)]
pub struct AxisTickLabel {
    pub y: f32,
    pub text: SmolStr,
}

#[derive(Clone, Debug)]
pub struct XTickLabel {
    pub x: f32,
    pub text: SmolStr,
}

#[derive(Clone, Debug)]
pub struct LegendEntry {
    pub color: Color,
    pub label: SmolStr,
    pub is_line: bool,
}

#[derive(Clone, Debug)]
pub struct StatPill {
    pub label: SmolStr,
    pub value: SmolStr,
    pub color: Color,
}

#[derive(Clone, Debug)]
pub struct HoverTooltip {
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub title: SmolStr,
    pub lines: Vec<PlotTooltipLine>,
}

#[derive(Clone, Debug)]
pub struct BuiltChart {
    pub plot: PlotRect,
    pub content: ChartContent,
    pub left_ticks: Vec<AxisTickLabel>,
    pub right_ticks: Vec<AxisTickLabel>,
    pub x_ticks: Vec<XTickLabel>,
    pub legend: Vec<LegendEntry>,
    pub stats: Vec<StatPill>,
    pub tooltip: Option<HoverTooltip>,
}

pub fn make_plot_rect(canvas_w: f32, canvas_h: f32) -> PlotRect {
    let w = (canvas_w - PLOT_PAD_X * 2.0).max(20.0);
    let h = (canvas_h - PLOT_PAD_TOP - PLOT_PAD_BOTTOM).max(20.0);
    PlotRect::new(PLOT_PAD_X, PLOT_PAD_TOP, w, h)
}

pub fn resolve_hover_index(
    series: &StatisticsSeries,
    plot: PlotRect,
    local_x: f32,
) -> Option<usize> {
    let raw = plot.x_to_index(local_x, series.len())?;
    match series {
        StatisticsSeries::OpenInterest(_) | StatisticsSeries::TakerVolume(_) => Some(raw),
        StatisticsSeries::LongShortRatio(points) => {
            if points
                .get(raw)
                .and_then(|p| ratio_shares(p.ratio))
                .is_some()
            {
                return Some(raw);
            }
            points
                .iter()
                .enumerate()
                .filter(|(_, p)| ratio_shares(p.ratio).is_some())
                .min_by_key(|(idx, _)| idx.abs_diff(raw))
                .map(|(idx, _)| idx)
        }
    }
}

pub struct ChartBuildInput<'a> {
    pub metric: MetricKind,
    pub series: &'a StatisticsSeries,
    pub meta: Option<&'a ListingMeta>,
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub hovered_index: Option<usize>,
    pub time_zone: UtcOffset,
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
}

pub fn build_chart(input: ChartBuildInput<'_>) -> BuiltChart {
    let plot = make_plot_rect(input.canvas_w, input.canvas_h);
    match input.series {
        StatisticsSeries::OpenInterest(points) => build_open_interest(
            points,
            input.meta,
            plot,
            input.hovered_index,
            input.time_zone,
            input.theme,
            input.lang,
        ),
        StatisticsSeries::LongShortRatio(points) => build_ratio(
            input.metric,
            points,
            plot,
            input.hovered_index,
            input.time_zone,
            input.theme,
            input.lang,
        ),
        StatisticsSeries::TakerVolume(points) => build_taker_volume(
            points,
            input.meta,
            plot,
            input.hovered_index,
            input.time_zone,
            input.theme,
            input.lang,
        ),
    }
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

fn label_with_unit(label: &str, unit: &str) -> SmolStr {
    if unit.is_empty() {
        SmolStr::new(label)
    } else {
        format_smolstr!("{label} ({unit})")
    }
}

fn compute_x_ticks(
    count: usize,
    timestamp_at: impl Fn(usize) -> i64,
    plot: PlotRect,
    time_zone: UtcOffset,
) -> Vec<XTickLabel> {
    if count == 0 {
        return Vec::new();
    }
    let min_gap = 96.0f32;
    let max_labels = ((plot.width / min_gap).floor() as usize).clamp(2, 5);
    let mut indices = Vec::with_capacity(max_labels);
    if count <= max_labels {
        for i in 0..count {
            indices.push(i);
        }
    } else {
        for slot in 0..max_labels {
            let idx = (slot * (count - 1)) / (max_labels - 1);
            if indices.last().copied() != Some(idx) {
                indices.push(idx);
            }
        }
    }
    let mut out = Vec::with_capacity(indices.len());
    let mut prev_x = f32::NEG_INFINITY;
    for idx in indices {
        let x = plot.index_to_x(idx, count);
        if x - prev_x < 84.0 {
            continue;
        }
        prev_x = x;
        out.push(XTickLabel {
            x,
            text: format_axis_time(timestamp_at(idx), time_zone),
        });
    }
    out
}

fn compute_line_scale(values: impl Iterator<Item = f64>) -> NiceScale {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for v in values {
        if v.is_finite() {
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    if !lo.is_finite() || !hi.is_finite() {
        return compute_nice_scale(0.0, 1.0, 5);
    }
    let span = (hi - lo).abs();
    let pad = if span < 1e-12 {
        (lo.abs() * 0.05).max(1.0)
    } else {
        span * 0.06
    };
    compute_nice_scale((lo - pad).max(0.0), hi + pad, 5)
}

fn build_open_interest(
    points: &[OpenInterestPoint],
    meta: Option<&ListingMeta>,
    plot: PlotRect,
    hovered_index: Option<usize>,
    time_zone: UtcOffset,
    theme: &Theme,
    lang: &LanguageState,
) -> BuiltChart {
    let count = points.len();
    let (base_unit, quote_unit) = unit_text(meta, lang);
    let amount_name = lang.text("widget.perpetual_statistics.amount");
    let value_name = lang.text("widget.perpetual_statistics.value");
    let col_amount = theme.series_color(0);
    let col_value = theme.series_color(1);
    let glow = theme.palette.glow;
    let qty_tick = meta.map(|m| m.precision.quantity_tick);
    let price_tick = meta.map(|m| m.precision.price_tick);

    let amount_scale = compute_line_scale(points.iter().map(|p| quantity_as_f64(p.quantity)));
    let has_notional = points.iter().any(|p| p.notional.is_some());
    let value_scale = if has_notional {
        compute_line_scale(
            points
                .iter()
                .filter_map(|p| p.notional)
                .map(quantity_as_f64),
        )
    } else {
        compute_nice_scale(0.0, 1.0, 5)
    };

    let mut content = ChartContent::new();
    let grid_ys: Vec<f32> = amount_scale
        .ticks
        .iter()
        .map(|&v| plot.value_to_y(v, amount_scale.min, amount_scale.max))
        .collect();
    push_horizontal_grid(&mut content, plot, &grid_ys, theme.palette.grid_line, true);

    let amount_pts: Vec<LogicalPoint> = points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            LogicalPoint::new(
                px(plot.index_to_x(i, count)),
                px(plot.value_to_y(
                    quantity_as_f64(p.quantity),
                    amount_scale.min,
                    amount_scale.max,
                )),
            )
        })
        .collect();

    if amount_pts.len() >= 2 {
        content
            .layers
            .push(ChartLayer::Mesh(ColoredMesh::area_strip(
                &amount_pts,
                plot.y + plot.height,
                col_amount.with_opacity(0.12),
                col_amount.with_opacity(0.0),
            )));
        content.layers.push(ChartLayer::Polyline(
            PolylineLayer::new(amount_pts.clone(), px(2.0), col_amount)
                .with_glow(glow.line_width, glow.line_alpha),
        ));
    }
    let amount_discs: Vec<DiscInstance> = amount_pts
        .iter()
        .map(|&pt| DiscInstance::new(pt, 2.2, col_amount))
        .collect();
    if !amount_discs.is_empty() {
        content.layers.push(ChartLayer::Discs(amount_discs));
    }

    let mut value_segments: Vec<Vec<LogicalPoint>> = Vec::new();
    let mut current_seg: Vec<LogicalPoint> = Vec::new();
    let mut value_discs: Vec<DiscInstance> = Vec::new();
    for (i, p) in points.iter().enumerate() {
        if let Some(notional) = p.notional {
            let pt = LogicalPoint::new(
                px(plot.index_to_x(i, count)),
                px(plot.value_to_y(quantity_as_f64(notional), value_scale.min, value_scale.max)),
            );
            current_seg.push(pt);
            value_discs.push(DiscInstance::new(pt, 2.2, col_value));
        } else if !current_seg.is_empty() {
            value_segments.push(std::mem::take(&mut current_seg));
        }
    }
    if !current_seg.is_empty() {
        value_segments.push(current_seg);
    }
    for seg in value_segments {
        if seg.len() >= 2 {
            content.layers.push(ChartLayer::Polyline(
                PolylineLayer::new(seg, px(2.0), col_value)
                    .with_glow(glow.line_width, glow.line_alpha * 0.9),
            ));
        }
    }
    if !value_discs.is_empty() {
        content.layers.push(ChartLayer::Discs(value_discs));
    }

    let tooltip = hovered_index.and_then(|idx| {
        let pt = points.get(idx)?;
        let x = plot.index_to_x(idx, count);
        let y_amount = plot.value_to_y(
            quantity_as_f64(pt.quantity),
            amount_scale.min,
            amount_scale.max,
        );
        push_vertical_crosshair(
            &mut content,
            plot,
            x,
            theme.palette.text_muted.with_opacity(0.65),
        );
        let mut beacons = vec![
            DiscInstance::new(LogicalPoint::new(px(x), px(y_amount)), 4.0, col_amount)
                .with_glow(glow.beacon_width, glow.beacon_alpha),
        ];
        let mut anchor_y = y_amount;
        if let Some(notional) = pt.notional {
            let y_val =
                plot.value_to_y(quantity_as_f64(notional), value_scale.min, value_scale.max);
            beacons.push(
                DiscInstance::new(LogicalPoint::new(px(x), px(y_val)), 4.0, col_value)
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
            );
            anchor_y = (y_amount + y_val) * 0.5;
        }
        content.layers.push(ChartLayer::Discs(beacons));

        let amount_val = format_quantity_value(quantity_as_f64(pt.quantity), qty_tick);
        let notional_val = pt.notional.map_or_else(
            || SmolStr::new_static("--"),
            |n| format_price_value(quantity_as_f64(n), price_tick),
        );
        Some(HoverTooltip {
            anchor_x: x,
            anchor_y,
            title: format_tooltip_time(pt.timestamp, time_zone),
            lines: vec![
                PlotTooltipLine {
                    label: amount_name.clone(),
                    value: amount_val,
                    color: col_amount,
                },
                PlotTooltipLine {
                    label: value_name.clone(),
                    value: notional_val,
                    color: col_value,
                },
            ],
        })
    });

    let left_ticks: Vec<AxisTickLabel> = amount_scale
        .ticks
        .iter()
        .rev()
        .map(|&v| AxisTickLabel {
            y: plot.value_to_y(v, amount_scale.min, amount_scale.max),
            text: format_compact(v, amount_scale.step),
        })
        .collect();
    let right_ticks: Vec<AxisTickLabel> = if has_notional {
        value_scale
            .ticks
            .iter()
            .rev()
            .map(|&v| AxisTickLabel {
                y: plot.value_to_y(v, value_scale.min, value_scale.max),
                text: format_compact(v, value_scale.step),
            })
            .collect()
    } else {
        Vec::new()
    };
    let x_ticks = compute_x_ticks(count, |i| points[i].timestamp, plot, time_zone);

    let legend = vec![
        LegendEntry {
            color: col_amount,
            label: label_with_unit(amount_name.as_str(), base_unit.as_str()),
            is_line: true,
        },
        LegendEntry {
            color: col_value,
            label: label_with_unit(value_name.as_str(), quote_unit.as_str()),
            is_line: true,
        },
    ];

    let mut stats = Vec::with_capacity(3);
    if let Some(last) = points.last() {
        stats.push(StatPill {
            label: amount_name,
            value: format_quantity_value(quantity_as_f64(last.quantity), qty_tick),
            color: col_amount,
        });
        if let Some(notional) = last.notional {
            stats.push(StatPill {
                label: value_name,
                value: format_price_value(quantity_as_f64(notional), price_tick),
                color: col_value,
            });
        }
        if let Some(first) = points.first()
            && points.len() >= 2
        {
            let start = quantity_as_f64(first.quantity);
            let end = quantity_as_f64(last.quantity);
            if start > 0.0 && end.is_finite() {
                let pct = ((end - start) / start) * 100.0;
                stats.push(StatPill {
                    label: SmolStr::new_static(""),
                    value: format_percent(pct, 2, true),
                    color: theme.market_color(pct >= 0.0),
                });
            }
        }
    }

    BuiltChart {
        plot,
        content,
        left_ticks,
        right_ticks,
        x_ticks,
        legend,
        stats,
        tooltip,
    }
}

fn build_ratio(
    metric: MetricKind,
    points: &[LongShortRatioPoint],
    plot: PlotRect,
    hovered_index: Option<usize>,
    time_zone: UtcOffset,
    theme: &Theme,
    lang: &LanguageState,
) -> BuiltChart {
    let count = points.len();
    let (long_key, short_key, ratio_key) = metric.ratio_label_keys().unwrap_or((
        "widget.perpetual_statistics.long_accounts",
        "widget.perpetual_statistics.short_accounts",
        "widget.perpetual_statistics.account_ratio",
    ));
    let long_label = lang.text(long_key);
    let short_label = lang.text(short_key);
    let ratio_label = lang.text(ratio_key);

    let col_long = theme.market_color(true);
    let col_short = theme.market_color(false);
    let col_ratio = theme.palette.text_primary;
    let glow = theme.palette.glow;

    let ratio_scale = compute_line_scale(
        points
            .iter()
            .filter(|p| ratio_shares(p.ratio).is_some())
            .map(|p| ratio_as_f64(p.ratio)),
    );

    let share_ticks: [(f64, &'static str); 5] = [
        (1.0, "100%"),
        (0.75, "75%"),
        (0.5, "50%"),
        (0.25, "25%"),
        (0.0, "0%"),
    ];

    let mut content = ChartContent::new();
    let grid_ys: Vec<f32> = share_ticks
        .iter()
        .map(|&(v, _)| plot.value_to_y(v, 0.0, 1.0))
        .collect();
    push_horizontal_grid(&mut content, plot, &grid_ys, theme.palette.grid_line, true);

    let step = if count > 0 {
        plot.width / count as f32
    } else {
        plot.width
    };
    let bar_w = (step * 0.62).clamp(3.0, 22.0);
    let baseline = plot.y + plot.height;
    let mut bars = Vec::with_capacity(count * 2);
    let mut ratio_segments: Vec<Vec<LogicalPoint>> = Vec::new();
    let mut current_seg: Vec<LogicalPoint> = Vec::new();
    let mut ratio_discs: Vec<DiscInstance> = Vec::new();

    for (i, pt) in points.iter().enumerate() {
        let Some((long_share, _short_share)) = ratio_shares(pt.ratio) else {
            if !current_seg.is_empty() {
                ratio_segments.push(std::mem::take(&mut current_seg));
            }
            continue;
        };
        let cx = plot.index_to_x(i, count);
        let split_y = plot.value_to_y(long_share, 0.0, 1.0);
        let is_hovered = hovered_index == Some(i);
        let alpha = if is_hovered { 0.92 } else { 0.72 };
        let gap = if plot.height > 40.0 { 1.0 } else { 0.0 };

        let long_top = (split_y + gap * 0.5).min(baseline);
        let mut long_bar =
            BarInstance::volume_bar(cx, bar_w, long_top, baseline, col_long.with_opacity(alpha));
        let short_bottom = (split_y - gap * 0.5).max(plot.y);
        let mut short_bar = BarInstance::volume_bar(
            cx,
            bar_w,
            plot.y,
            short_bottom,
            col_short.with_opacity(alpha),
        );
        if is_hovered {
            long_bar = long_bar.with_glow(glow.candle_width, glow.candle_alpha);
            short_bar = short_bar.with_glow(glow.candle_width, glow.candle_alpha);
        }
        bars.push(long_bar);
        bars.push(short_bar);

        let ry = plot.value_to_y(ratio_as_f64(pt.ratio), ratio_scale.min, ratio_scale.max);
        let rpt = LogicalPoint::new(px(cx), px(ry));
        current_seg.push(rpt);
        ratio_discs.push(DiscInstance::new(rpt, 2.2, col_ratio));
    }
    if !current_seg.is_empty() {
        ratio_segments.push(current_seg);
    }

    if !bars.is_empty() {
        content.layers.push(ChartLayer::Bars(bars));
    }

    let mid_y = plot.value_to_y(0.5, 0.0, 1.0);
    content.layers.push(ChartLayer::Polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(plot.x), px(mid_y)),
                LogicalPoint::new(px(plot.x + plot.width), px(mid_y)),
            ],
            px(1.0),
            theme.palette.text_muted.with_opacity(0.32),
        )
        .with_dash(3.0, 3.0),
    ));

    for seg in ratio_segments {
        if seg.len() >= 2 {
            content.layers.push(ChartLayer::Polyline(
                PolylineLayer::new(seg, px(2.0), col_ratio)
                    .with_glow(glow.line_width * 0.8, glow.line_alpha),
            ));
        }
    }
    if !ratio_discs.is_empty() {
        content.layers.push(ChartLayer::Discs(ratio_discs));
    }

    let tooltip = hovered_index.and_then(|idx| {
        let pt = points.get(idx)?;
        let (long_share, short_share) = ratio_shares(pt.ratio)?;
        let x = plot.index_to_x(idx, count);
        let ry = plot.value_to_y(ratio_as_f64(pt.ratio), ratio_scale.min, ratio_scale.max);
        push_vertical_crosshair(
            &mut content,
            plot,
            x,
            theme.palette.text_muted.with_opacity(0.75),
        );
        content.layers.push(ChartLayer::Discs(vec![
            DiscInstance::new(LogicalPoint::new(px(x), px(ry)), 4.0, col_ratio)
                .with_glow(glow.beacon_width, glow.beacon_alpha),
        ]));
        Some(HoverTooltip {
            anchor_x: x,
            anchor_y: ry,
            title: format_tooltip_time(pt.timestamp, time_zone),
            lines: vec![
                PlotTooltipLine {
                    label: long_label.clone(),
                    value: format_share(long_share),
                    color: col_long,
                },
                PlotTooltipLine {
                    label: short_label.clone(),
                    value: format_share(short_share),
                    color: col_short,
                },
                PlotTooltipLine {
                    label: ratio_label.clone(),
                    value: format_ratio(ratio_as_f64(pt.ratio)),
                    color: col_ratio,
                },
            ],
        })
    });

    let left_ticks: Vec<AxisTickLabel> = share_ticks
        .iter()
        .map(|&(v, label)| AxisTickLabel {
            y: plot.value_to_y(v, 0.0, 1.0),
            text: SmolStr::new_static(label),
        })
        .collect();
    let right_ticks: Vec<AxisTickLabel> = ratio_scale
        .ticks
        .iter()
        .rev()
        .map(|&v| AxisTickLabel {
            y: plot.value_to_y(v, ratio_scale.min, ratio_scale.max),
            text: format_ratio(v),
        })
        .collect();
    let x_ticks = compute_x_ticks(count, |i| points[i].timestamp, plot, time_zone);

    let legend = vec![
        LegendEntry {
            color: col_long,
            label: long_label.clone(),
            is_line: false,
        },
        LegendEntry {
            color: col_short,
            label: short_label.clone(),
            is_line: false,
        },
        LegendEntry {
            color: col_ratio,
            label: ratio_label.clone(),
            is_line: true,
        },
    ];

    let mut stats = Vec::with_capacity(3);
    if let Some((last, (long_share, short_share))) = points
        .iter()
        .rev()
        .find_map(|p| ratio_shares(p.ratio).map(|shares| (p, shares)))
    {
        stats.push(StatPill {
            label: SmolStr::new_static(""),
            value: format_share(long_share),
            color: col_long,
        });
        stats.push(StatPill {
            label: SmolStr::new_static(""),
            value: format_share(short_share),
            color: col_short,
        });
        stats.push(StatPill {
            label: ratio_label,
            value: format_ratio(ratio_as_f64(last.ratio)),
            color: col_ratio,
        });
    }

    BuiltChart {
        plot,
        content,
        left_ticks,
        right_ticks,
        x_ticks,
        legend,
        stats,
        tooltip,
    }
}

fn build_taker_volume(
    points: &[TakerVolumePoint],
    meta: Option<&ListingMeta>,
    plot: PlotRect,
    hovered_index: Option<usize>,
    time_zone: UtcOffset,
    theme: &Theme,
    lang: &LanguageState,
) -> BuiltChart {
    let count = points.len();
    let (base_unit, _) = unit_text(meta, lang);
    let buy_label = lang.text("widget.perpetual_statistics.buy_volume");
    let sell_label = lang.text("widget.perpetual_statistics.sell_volume");
    let col_buy = theme.market_color(true);
    let col_sell = theme.market_color(false);
    let glow = theme.palette.glow;
    let qty_tick = meta.map(|m| m.precision.quantity_tick);

    let max_vol = points
        .iter()
        .flat_map(|p| {
            [
                quantity_as_f64(p.buy_volume),
                quantity_as_f64(p.sell_volume),
            ]
        })
        .filter(|v| v.is_finite())
        .fold(0.0f64, f64::max);
    let vol_scale = compute_nice_scale(0.0, if max_vol > 0.0 { max_vol } else { 1.0 }, 5);

    let mut content = ChartContent::new();
    let grid_ys: Vec<f32> = vol_scale
        .ticks
        .iter()
        .map(|&v| plot.value_to_y(v, 0.0, vol_scale.max))
        .collect();
    push_horizontal_grid(&mut content, plot, &grid_ys, theme.palette.grid_line, true);

    let step = if count > 0 {
        plot.width / count as f32
    } else {
        plot.width
    };
    let pair_gap = (step * 0.08).clamp(1.0, 3.0);
    let single_w = ((step * 0.74 - pair_gap) * 0.5).clamp(2.0, 14.0);
    let half_offset = (single_w + pair_gap) * 0.5;
    let baseline = plot.y + plot.height;

    let mut bars = Vec::with_capacity(count * 2);
    for (i, pt) in points.iter().enumerate() {
        let cx = plot.index_to_x(i, count);
        let buy_y = plot.value_to_y(quantity_as_f64(pt.buy_volume), 0.0, vol_scale.max);
        let sell_y = plot.value_to_y(quantity_as_f64(pt.sell_volume), 0.0, vol_scale.max);
        let is_hovered = hovered_index == Some(i);
        let alpha = if is_hovered { 0.96 } else { 0.80 };

        let mut buy_bar = BarInstance::volume_bar(
            cx - half_offset,
            single_w,
            buy_y,
            baseline,
            col_buy.with_opacity(alpha),
        );
        let mut sell_bar = BarInstance::volume_bar(
            cx + half_offset,
            single_w,
            sell_y,
            baseline,
            col_sell.with_opacity(alpha),
        );
        if is_hovered {
            buy_bar = buy_bar.with_glow(glow.active_candle_width * 0.6, glow.active_candle_alpha);
            sell_bar = sell_bar.with_glow(glow.active_candle_width * 0.6, glow.active_candle_alpha);
        }
        bars.push(buy_bar);
        bars.push(sell_bar);
    }
    if !bars.is_empty() {
        content.layers.push(ChartLayer::Bars(bars));
    }

    let tooltip = hovered_index.and_then(|idx| {
        let pt = points.get(idx)?;
        let cx = plot.index_to_x(idx, count);
        let buy_y = plot.value_to_y(quantity_as_f64(pt.buy_volume), 0.0, vol_scale.max);
        let sell_y = plot.value_to_y(quantity_as_f64(pt.sell_volume), 0.0, vol_scale.max);
        push_vertical_crosshair(
            &mut content,
            plot,
            cx,
            theme.palette.text_muted.with_opacity(0.75),
        );
        Some(HoverTooltip {
            anchor_x: cx,
            anchor_y: buy_y.min(sell_y),
            title: format_tooltip_time(pt.timestamp, time_zone),
            lines: vec![
                PlotTooltipLine {
                    label: buy_label.clone(),
                    value: format_quantity_value(quantity_as_f64(pt.buy_volume), qty_tick),
                    color: col_buy,
                },
                PlotTooltipLine {
                    label: sell_label.clone(),
                    value: format_quantity_value(quantity_as_f64(pt.sell_volume), qty_tick),
                    color: col_sell,
                },
            ],
        })
    });

    let right_ticks: Vec<AxisTickLabel> = vol_scale
        .ticks
        .iter()
        .rev()
        .map(|&v| AxisTickLabel {
            y: plot.value_to_y(v, 0.0, vol_scale.max),
            text: format_compact(v, vol_scale.step),
        })
        .collect();
    let x_ticks = compute_x_ticks(count, |i| points[i].timestamp, plot, time_zone);

    let legend = vec![
        LegendEntry {
            color: col_buy,
            label: label_with_unit(buy_label.as_str(), base_unit.as_str()),
            is_line: false,
        },
        LegendEntry {
            color: col_sell,
            label: label_with_unit(sell_label.as_str(), base_unit.as_str()),
            is_line: false,
        },
    ];

    let mut stats = Vec::with_capacity(2);
    if let Some(last) = points.last() {
        stats.push(StatPill {
            label: buy_label,
            value: format_quantity_value(quantity_as_f64(last.buy_volume), qty_tick),
            color: col_buy,
        });
        stats.push(StatPill {
            label: sell_label,
            value: format_quantity_value(quantity_as_f64(last.sell_volume), qty_tick),
            color: col_sell,
        });
    }

    BuiltChart {
        plot,
        content,
        left_ticks: Vec::new(),
        right_ticks,
        x_ticks,
        legend,
        stats,
        tooltip,
    }
}
