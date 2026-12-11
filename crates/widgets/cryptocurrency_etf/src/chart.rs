use smol_str::SmolStr;
use ui_core::{
    chart::{BarInstance, ChartContent, ChartLayer, ColoredMesh, DiscInstance, PolylineLayer},
    color::Color,
    math::{LogicalPoint, px},
};
use ui_kit::{
    finance::plot_frame::{
        NiceScale, PlotRect, PlotTooltipLine, compute_nice_scale, push_horizontal_grid,
        push_vertical_crosshair,
    },
    theme::Theme,
};
use widget::prelude::LanguageState;

use crate::model::{
    EtfDataset, EtfDay, EtfFundSelection, EtfWindow, flow_caption, format_axis_tick,
    format_header_date, format_money, format_short_date, format_signed_money,
};

const PLOT_PAD_X: f32 = 10.0;
const PLOT_PAD_TOP: f32 = 12.0;
const PLOT_PAD_BOTTOM: f32 = 10.0;
const MIN_X_TICK_GAP_PX: f32 = 68.0;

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
pub struct HoverTooltip {
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub title: SmolStr,
    pub lines: Vec<PlotTooltipLine>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EtfKpiSnapshot {
    pub date: SmolStr,
    pub flow_caption: SmolStr,
    pub flow_value: SmolStr,
    pub flow_numeric: f64,
    pub net_assets_value: Option<SmolStr>,
}

#[derive(Clone, Debug)]
pub struct BuiltEtfChart {
    pub plot: PlotRect,
    pub content: ChartContent,
    pub left_ticks: Vec<AxisTickLabel>,
    pub right_ticks: Vec<AxisTickLabel>,
    pub x_ticks: Vec<XTickLabel>,
    pub kpi: Option<EtfKpiSnapshot>,
    pub tooltip: Option<HoverTooltip>,
    pub show_net_assets: bool,
}

pub struct ChartBuildInput<'a> {
    pub dataset: &'a EtfDataset,
    pub fund: &'a EtfFundSelection,
    pub window: EtfWindow,
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub hovered_index: Option<usize>,
    pub hover_local_y: Option<f32>,
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
}

pub fn make_plot_rect(canvas_w: f32, canvas_h: f32) -> PlotRect {
    let w = (canvas_w - PLOT_PAD_X * 2.0).max(20.0);
    let h = (canvas_h - PLOT_PAD_TOP - PLOT_PAD_BOTTOM).max(20.0);
    PlotRect::new(PLOT_PAD_X, PLOT_PAD_TOP, w, h)
}

pub fn resolve_hover_index(
    dataset: &EtfDataset,
    window: EtfWindow,
    plot: PlotRect,
    local_x: f32,
) -> Option<usize> {
    let count = dataset.days_for_window(window).len();
    plot.x_to_index(local_x, count)
}

pub fn flow_value_color(value: f64, theme: &Theme) -> Color {
    if value > 0.0 {
        theme.market_color(true)
    } else if value < 0.0 {
        theme.market_color(false)
    } else {
        theme.palette.text_primary
    }
}

pub fn net_assets_series_color(theme: &Theme) -> Color {
    theme.series_color(0)
}

pub fn build_etf_chart(input: ChartBuildInput<'_>) -> BuiltEtfChart {
    let plot = make_plot_rect(input.canvas_w, input.canvas_h);
    let days = input.dataset.days_for_window(input.window);
    let show_net_assets = input.fund.is_all();

    if days.is_empty() {
        return BuiltEtfChart {
            plot,
            content: ChartContent::default(),
            left_ticks: Vec::new(),
            right_ticks: Vec::new(),
            x_ticks: Vec::new(),
            kpi: None,
            tooltip: None,
            show_net_assets,
        };
    }

    let count = days.len();
    let flows: Vec<f64> = days
        .iter()
        .map(|day| input.dataset.flow_for(day, input.fund).unwrap_or(0.0))
        .collect();

    let flow_scale = compute_flow_scale(&flows);
    let assets_scale = show_net_assets.then(|| compute_net_assets_scale(days));

    let palette = &input.theme.palette;
    let glow = palette.glow;
    let line_color = net_assets_series_color(input.theme);

    let mut content = ChartContent::new();

    let flow_tick_ys: Vec<f32> = flow_scale
        .ticks
        .iter()
        .map(|&v| plot.value_to_y(v, flow_scale.min, flow_scale.max))
        .collect();
    push_horizontal_grid(&mut content, plot, &flow_tick_ys, palette.grid_line, true);

    let zero_y = plot.value_to_y(0.0, flow_scale.min, flow_scale.max);
    content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(plot.x), px(zero_y)),
            LogicalPoint::new(px(plot.x + plot.width), px(zero_y)),
        ],
        px(1.0),
        palette.text_dim.with_opacity(0.42),
    )));

    let valid_hover = input.hovered_index.filter(|&idx| idx < count);
    let step = plot.width / count as f32;
    let bar_w = (step * 0.66).clamp(2.0, 18.0);

    let mut bars = Vec::with_capacity(count);
    for (idx, &flow) in flows.iter().enumerate() {
        let cx = plot.index_to_x(idx, count);
        let value_y = plot.value_to_y(flow, flow_scale.min, flow_scale.max);
        let (top_y, bottom_y) = if (value_y - zero_y).abs() < 1.5 {
            if flow > 0.0 {
                (zero_y - 1.5, zero_y)
            } else if flow < 0.0 {
                (zero_y, zero_y + 1.5)
            } else {
                (zero_y - 0.75, zero_y + 0.75)
            }
        } else {
            (value_y.min(zero_y), value_y.max(zero_y))
        };
        let base_color = if flow > 0.0 {
            input.theme.market_color(true)
        } else if flow < 0.0 {
            input.theme.market_color(false)
        } else {
            palette.text_dim.with_opacity(0.55)
        };
        let is_hovered = valid_hover == Some(idx);
        let color = if valid_hover.is_some() && !is_hovered {
            base_color.with_opacity(0.72)
        } else {
            base_color
        };
        let mut bar = BarInstance::volume_bar(cx, bar_w, top_y, bottom_y, color);
        if is_hovered {
            bar = bar.with_glow(glow.candle_width, glow.candle_alpha);
        }
        bars.push(bar);
    }
    content.layers.push(ChartLayer::Bars(bars));

    if let Some(scale) = &assets_scale {
        let line_points: Vec<LogicalPoint> = days
            .iter()
            .enumerate()
            .map(|(idx, day)| {
                let x = plot.index_to_x(idx, count);
                let y = plot.value_to_y(day.net_assets, scale.min, scale.max);
                LogicalPoint::new(px(x), px(y))
            })
            .collect();
        if line_points.len() >= 2 {
            content
                .layers
                .push(ChartLayer::Mesh(ColoredMesh::area_strip(
                    &line_points,
                    plot.y + plot.height,
                    line_color.with_opacity(0.11),
                    line_color.with_opacity(0.0),
                )));
            content.layers.push(ChartLayer::Polyline(
                PolylineLayer::new(line_points, px(1.8), line_color)
                    .with_glow(glow.line_width, glow.line_alpha),
            ));
        } else if let Some(&pt) = line_points.first() {
            content.layers.push(ChartLayer::Discs(vec![
                DiscInstance::new(pt, 3.2, line_color)
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
            ]));
        }
    }

    let flow_name = match input.fund {
        EtfFundSelection::All => SmolStr::new_static("ETF"),
        EtfFundSelection::Named(name) => name.clone(),
    };

    let tooltip = if let Some(idx) = valid_hover {
        let day = &days[idx];
        let flow = flows[idx];
        let hx = plot.index_to_x(idx, count);
        let flow_y = plot.value_to_y(flow, flow_scale.min, flow_scale.max);

        push_vertical_crosshair(
            &mut content,
            plot,
            hx,
            palette.text_muted.with_opacity(0.75),
        );

        let mut beacons = Vec::with_capacity(2);
        let flow_col = flow_value_color(flow, input.theme);
        beacons.push(
            DiscInstance::new(LogicalPoint::new(px(hx), px(flow_y)), 2.8, flow_col)
                .with_glow(glow.beacon_width * 0.55, glow.beacon_alpha * 0.7),
        );
        let mut anchor_y = input.hover_local_y.unwrap_or(flow_y);
        if let Some(scale) = &assets_scale {
            let ay = plot.value_to_y(day.net_assets, scale.min, scale.max);
            beacons.push(
                DiscInstance::new(LogicalPoint::new(px(hx), px(ay)), 3.5, line_color)
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
            );
            if input.hover_local_y.is_none() {
                anchor_y = ay;
            }
        }
        content.layers.push(ChartLayer::Discs(beacons));

        let mut lines = Vec::with_capacity(if show_net_assets { 2 } else { 1 });
        lines.push(PlotTooltipLine {
            label: flow_caption(input.lang, flow, flow_name.as_str()),
            value: format_signed_money(flow),
            color: flow_col,
        });
        if show_net_assets {
            lines.push(PlotTooltipLine {
                label: input
                    .lang
                    .text("widget.cryptocurrency_etf.total_net_assets"),
                value: format_money(day.net_assets),
                color: line_color,
            });
        }
        Some(HoverTooltip {
            anchor_x: hx,
            anchor_y,
            title: format_header_date(day.date),
            lines,
        })
    } else {
        None
    };

    let focus_idx = valid_hover.unwrap_or(count - 1);
    let focus_day = &days[focus_idx];
    let focus_flow = flows[focus_idx];
    let kpi = Some(EtfKpiSnapshot {
        date: format_header_date(focus_day.date),
        flow_caption: flow_caption(input.lang, focus_flow, flow_name.as_str()),
        flow_value: format_signed_money(focus_flow),
        flow_numeric: focus_flow,
        net_assets_value: show_net_assets.then(|| format_money(focus_day.net_assets)),
    });

    let left_ticks = build_axis_ticks(&flow_scale, plot);
    let right_ticks = assets_scale
        .as_ref()
        .map_or_else(Vec::new, |scale| build_axis_ticks(scale, plot));
    let x_ticks = build_x_ticks(days, plot);

    BuiltEtfChart {
        plot,
        content,
        left_ticks,
        right_ticks,
        x_ticks,
        kpi,
        tooltip,
        show_net_assets,
    }
}

fn compute_flow_scale(flows: &[f64]) -> NiceScale {
    let mut lo = 0.0f64;
    let mut hi = 0.0f64;
    for &v in flows {
        if v.is_finite() {
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    if lo == 0.0 && hi == 0.0 {
        return compute_nice_scale(-1.0, 1.0, 5);
    }
    let span = (hi - lo).max(1e-6);
    if lo < 0.0 {
        lo -= span * 0.08;
    }
    if hi > 0.0 {
        hi += span * 0.08;
    }
    compute_nice_scale(lo, hi, 5)
}

fn compute_net_assets_scale(days: &[EtfDay]) -> NiceScale {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for day in days {
        if day.net_assets.is_finite() {
            lo = lo.min(day.net_assets);
            hi = hi.max(day.net_assets);
        }
    }
    if !lo.is_finite() || !hi.is_finite() {
        return compute_nice_scale(0.0, 1.0, 5);
    }
    let span = (hi - lo).abs();
    let pad = if span < 1e-9 {
        (hi.abs() * 0.08).max(1.0)
    } else {
        span * 0.06
    };
    let adjusted_lo = if lo >= 0.0 && lo <= span {
        0.0
    } else {
        lo - pad
    };
    let adjusted_hi = if hi <= 0.0 && hi.abs() <= span {
        0.0
    } else {
        hi + pad
    };
    compute_nice_scale(adjusted_lo, adjusted_hi, 5)
}

fn build_axis_ticks(scale: &NiceScale, plot: PlotRect) -> Vec<AxisTickLabel> {
    let mut ticks: Vec<AxisTickLabel> = scale
        .ticks
        .iter()
        .map(|&v| AxisTickLabel {
            y: plot.value_to_y(v, scale.min, scale.max),
            text: format_axis_tick(v, scale.step),
        })
        .collect();
    ticks.sort_by(|a, b| a.y.total_cmp(&b.y));
    ticks
}

fn build_x_ticks(days: &[EtfDay], plot: PlotRect) -> Vec<XTickLabel> {
    let count = days.len();
    if count == 0 {
        return Vec::new();
    }
    let max_labels = ((plot.width / MIN_X_TICK_GAP_PX).floor() as usize).clamp(2, 6);
    let mut indices = Vec::with_capacity(max_labels);
    if count <= max_labels {
        for idx in 0..count {
            indices.push(idx);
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
        if x - prev_x < MIN_X_TICK_GAP_PX - 6.0 {
            continue;
        }
        prev_x = x;
        out.push(XTickLabel {
            x,
            text: format_short_date(days[idx].date),
        });
    }
    out
}
