use smol_str::SmolStr;
use ui_core::{
    chart::{ChartContent, ChartLayer, PolylineLayer},
    color::Color,
    math::{LogicalEdges, LogicalPoint, LogicalRect, px},
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};

use crate::{
    kit::{GlassOverlay, UiContext},
    theme::TextRole,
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
    } else if (raw_max - raw_min).abs() < 1e-12 {
        if raw_min.abs() < 1e-12 {
            (0.0, 1.0)
        } else {
            let pad = raw_min.abs() * 0.1;
            (raw_min - pad, raw_max + pad)
        }
    } else {
        (raw_min.min(raw_max), raw_min.max(raw_max))
    };

    let range = nice_number(hi - lo, false);
    let step = nice_number(range / (target - 1) as f64, true).max(1e-12);
    lo = (lo / step).floor() * step;
    hi = (hi / step).ceil() * step;

    let mut ticks = Vec::with_capacity(target + 2);
    let mut v = lo;
    let mut guard = 0usize;
    while v <= hi + step * 0.25 && guard < 24 {
        let clean = if v.abs() < step * 1e-6 { 0.0 } else { v };
        ticks.push(clean);
        v += step;
        guard += 1;
    }
    NiceScale {
        min: lo,
        max: hi,
        step,
        ticks,
    }
}

fn nice_number(range: f64, round: bool) -> f64 {
    let exp = range.abs().max(1e-12).log10().floor();
    let frac = range / 10f64.powf(exp);
    let nice = if round {
        if frac < 1.5 {
            1.0
        } else if frac < 3.0 {
            2.0
        } else if frac < 7.0 {
            5.0
        } else {
            10.0
        }
    } else if frac <= 1.0 {
        1.0
    } else if frac <= 2.0 {
        2.0
    } else if frac <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * 10f64.powf(exp)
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
        let span = (max - min).abs().max(1e-12);
        let norm = ((value - min) / span).clamp(0.0, 1.0) as f32;
        self.y + (1.0 - norm) * self.height
    }

    pub fn index_to_x(&self, index: usize, count: usize) -> f32 {
        if count <= 1 {
            return self.x + self.width * 0.5;
        }
        let step = self.width / count as f32;
        self.x + (index as f32 + 0.5) * step
    }

    pub fn x_to_index(&self, local_x: f32, count: usize) -> Option<usize> {
        if count == 0 || local_x < self.x || local_x > self.x + self.width {
            return None;
        }
        let norm = ((local_x - self.x) / self.width.max(1.0)).clamp(0.0, 0.9999);
        Some(((norm * count as f32).floor() as usize).min(count - 1))
    }

    pub fn to_logical(self) -> LogicalRect {
        LogicalRect::new(px(self.x), px(self.y), px(self.width), px(self.height))
    }
}

pub fn push_horizontal_grid(
    content: &mut ChartContent,
    plot: PlotRect,
    tick_ys: &[f32],
    color: Color,
    dashed: bool,
) {
    for &y in tick_ys {
        let mut line = PolylineLayer::new(
            vec![
                LogicalPoint::new(px(plot.x), px(y)),
                LogicalPoint::new(px(plot.x + plot.width), px(y)),
            ],
            px(1.0),
            color,
        );
        if dashed {
            line = line.with_dash(2.0, 3.0);
        }
        content.layers.push(ChartLayer::Polyline(line));
    }
}

pub fn push_vertical_crosshair(content: &mut ChartContent, plot: PlotRect, x: f32, color: Color) {
    content.layers.push(ChartLayer::Polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(x), px(plot.y)),
                LogicalPoint::new(px(x), px(plot.y + plot.height)),
            ],
            px(1.0),
            color,
        )
        .with_dash(4.0, 3.0),
    ));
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
    placement: PlotTooltipPlacement,
    title: SmolStr,
    lines: &[PlotTooltipLine],
) -> NodeId {
    let tip_w = 186.0f32;
    let tip_h = 26.0 + lines.len() as f32 * 18.0;
    let x = if placement.anchor_x + 12.0 + tip_w <= placement.container_w - 6.0 {
        placement.anchor_x + 12.0
    } else {
        (placement.anchor_x - 12.0 - tip_w).max(6.0)
    };
    let y = placement
        .anchor_y
        .clamp(6.0, (placement.container_h - tip_h - 6.0).max(6.0));

    let card = GlassOverlay::new()
        .layout(
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(x), px(y))
                .width(px(tip_w))
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(3.0)),
        )
        .z_index(110)
        .mount(ctx, parent);
    ctx.window
        .tree
        .rare_mut(card)
        .expect("live tooltip card")
        .pointer_transparent = true;
    ctx.mount_text(
        card,
        title,
        TextRole::Micro,
        ctx.theme.palette.text_muted,
        LayoutStyle::default(),
    );
    for line in lines {
        let row = ctx.mount_box(
            card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_between()
                .align_center(),
            VisualStyle::default(),
        );
        ctx.mount_text(
            row,
            line.label.clone(),
            TextRole::Micro,
            ctx.theme.palette.text_secondary,
            LayoutStyle::default(),
        );
        ctx.mount_text(
            row,
            line.value.clone(),
            TextRole::Numeric,
            line.color,
            LayoutStyle::default(),
        );
    }
    card
}
