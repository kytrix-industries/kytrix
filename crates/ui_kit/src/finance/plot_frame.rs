use smol_str::SmolStr;
use ui_core::{
    chart::{ChartContent, ChartLayer, PolylineLayer},
    color::Color,
    math::{LogicalEdges, LogicalPoint, px},
    tree::NodeId,
};

use crate::{
    kit::{
        context::{UiContext, col_g, row_c},
        surface::GlassOverlay,
    },
    theme::{TextRole, clamp_f32, clamp_f64},
};

#[derive(Clone, Debug, PartialEq)]
pub struct NiceScale {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub ticks: Vec<f64>,
}

pub fn compute_nice_scale(raw_min: f64, raw_max: f64, max_ticks: usize) -> NiceScale {
    let target = max_ticks.clamp(2, 12);
    let (mut lo, mut hi) = if !raw_min.is_finite() || !raw_max.is_finite() {
        (0.0, 1.0)
    } else {
        let (a, b) = (
            raw_min.min(raw_max).clamp(-1e150, 1e150),
            raw_min.max(raw_max).clamp(-1e150, 1e150),
        );
        if b - a < 1e-12 {
            if a.abs() < 1e-12 {
                (0.0, 1.0)
            } else {
                let pad = a.abs() * 0.1;
                (a - pad, b + pad)
            }
        } else {
            (a, b)
        }
    };
    let range = nice_number(hi - lo, false);
    let step = nice_number(range / (target - 1) as f64, true)
        .max(lo.abs().max(hi.abs()) * 1e-12)
        .max(1e-12);
    (lo, hi) = ((lo / step).floor() * step, (hi / step).ceil() * step);
    let mut ticks = Vec::with_capacity(target + 2);
    for i in 0..24usize {
        let v = lo + i as f64 * step;
        if v > hi + step * 0.25 {
            break;
        }
        ticks.push(if v.abs() < step * 1e-6 { 0.0 } else { v });
    }
    NiceScale {
        min: lo,
        max: hi,
        step,
        ticks,
    }
}

fn nice_number(range: f64, round: bool) -> f64 {
    let safe = range.abs().max(1e-12);
    let pow10 = 10f64.powf(safe.log10().floor());
    let frac = safe / pow10;
    let table: [(f64, f64); 3] = if round {
        [(1.5, 1.0), (3.0, 2.0), (7.0, 5.0)]
    } else {
        [(1.0, 1.0), (2.0, 2.0), (5.0, 5.0)]
    };
    table
        .iter()
        .find(|&&(t, _)| if round { frac < t } else { frac <= t })
        .map_or(10.0, |&(_, v)| v)
        * pow10
}

#[derive(Clone, Copy, Debug)]
pub struct PlotRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl PlotRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
    pub fn value_to_y(&self, value: f64, min: f64, max: f64) -> f32 {
        if !(value.is_finite() && min.is_finite() && max.is_finite()) {
            return self.y + self.height;
        }
        let (lo, hi) = (min.min(max), min.max(max));
        let norm = clamp_f64((value - lo) / (hi - lo).max(1e-12), 0.0, 1.0) as f32;
        self.y + (1.0 - norm) * self.height
    }
    pub fn index_to_x(&self, index: usize, count: usize) -> f32 {
        if count <= 1 {
            self.x + self.width * 0.5
        } else {
            self.x + (index as f32 + 0.5) * (self.width / count as f32)
        }
    }
    pub fn x_to_index(&self, local_x: f32, count: usize) -> Option<usize> {
        if count == 0
            || !local_x.is_finite()
            || !(self.width > 0.0 && self.width.is_finite())
            || local_x < self.x
            || local_x > self.x + self.width
        {
            return None;
        }
        let norm = clamp_f32((local_x - self.x) / self.width, 0.0, 0.9999);
        Some(((norm * count as f32).floor() as usize).min(count - 1))
    }
}

fn push_seg(
    content: &mut ChartContent,
    a: (f32, f32),
    b: (f32, f32),
    color: Color,
    dash: Option<(f32, f32)>,
) {
    let mut line = PolylineLayer::new(
        vec![
            LogicalPoint::new(px(a.0), px(a.1)),
            LogicalPoint::new(px(b.0), px(b.1)),
        ],
        px(1.0),
        color,
    );
    if let Some((d, g)) = dash {
        line = line.with_dash(d, g);
    }
    content.layers.push(ChartLayer::Polyline(line));
}

pub fn push_horizontal_grid(
    content: &mut ChartContent,
    plot: PlotRect,
    tick_ys: &[f32],
    color: Color,
    dashed: bool,
) {
    let dash = dashed.then_some((2.0, 3.0));
    for &y in tick_ys {
        push_seg(content, (plot.x, y), (plot.x + plot.width, y), color, dash);
    }
}

pub fn push_vertical_crosshair(content: &mut ChartContent, plot: PlotRect, x: f32, color: Color) {
    push_seg(
        content,
        (x, plot.y),
        (x, plot.y + plot.height),
        color,
        Some((4.0, 3.0)),
    );
}

#[derive(Clone, Debug)]
pub struct PlotTooltipLine {
    pub label: SmolStr,
    pub value: SmolStr,
    pub color: Color,
}

#[derive(Clone, Copy, Debug)]
pub struct PlotTooltipPlacement {
    pub container_w: f32,
    pub container_h: f32,
    pub anchor_x: f32,
    pub anchor_y: f32,
}

pub fn mount_clamped_tooltip(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    pl: PlotTooltipPlacement,
    title: SmolStr,
    lines: &[PlotTooltipLine],
) -> NodeId {
    let (tip_w, tip_h) = (186.0f32, 26.0 + lines.len() as f32 * 18.0);
    let x = if pl.anchor_x + 12.0 + tip_w <= pl.container_w - 6.0 {
        pl.anchor_x + 12.0
    } else {
        (pl.anchor_x - 12.0 - tip_w).max(6.0)
    };
    let y = clamp_f32(pl.anchor_y, 6.0, (pl.container_h - tip_h - 6.0).max(6.0));
    let card = GlassOverlay::new()
        .layout(
            col_g(3.0)
                .absolute()
                .inset_xy(px(x), px(y))
                .width(px(tip_w))
                .padding(LogicalEdges::all(px(8.0))),
        )
        .z_index(110)
        .mount(ctx, parent);
    ctx.set_pointer_transparent(card);
    let p = ctx.theme.palette;
    ctx.text(card, title, TextRole::Micro, p.text_muted);
    for line in lines {
        let row = ctx.mount_box_plain(card, row_c(0.0).width_percent(1.0).justify_between());
        ctx.text(row, line.label.clone(), TextRole::Micro, p.text_secondary);
        ctx.text(row, line.value.clone(), TextRole::Numeric, line.color);
    }
    card
}
