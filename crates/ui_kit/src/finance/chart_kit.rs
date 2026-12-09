use ui_core::{
    chart::{BarInstance, ChartContent, ChartLayer, ColoredMesh, DiscInstance, PolylineLayer},
    math::{LogicalPoint, LogicalPx, px},
    style::LayoutStyle,
    tree::NodeId,
};

use crate::kit::UiContext;

pub struct Sparkline<'a> {
    pub values: &'a [f32],
    pub width: LogicalPx,
    pub height: LogicalPx,
    pub positive: bool,
    pub area_fill: bool,
}

impl<'a> Sparkline<'a> {
    pub const fn new(values: &'a [f32], positive: bool) -> Self {
        Self {
            values,
            width: px(56.0),
            height: px(18.0),
            positive,
            area_fill: true,
        }
    }

    pub const fn size(mut self, width: LogicalPx, height: LogicalPx) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    pub fn build_chart(&self, ctx: &UiContext<'_>) -> ChartContent {
        let mut content = ChartContent::default();
        if self.values.len() < 2 {
            return content;
        }
        let w = self.width.value().max(4.0);
        let h = self.height.value().max(4.0);
        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        for &v in self.values {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
        let span = (max_v - min_v).max(1e-4);
        let pad = 2.0;
        let usable_h = (h - pad * 2.0).max(2.0);
        let n = self.values.len();
        let pts: Vec<LogicalPoint> = self
            .values
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let x = (i as f32 / (n - 1) as f32) * w;
                let y = pad + (1.0 - (v - min_v) / span) * usable_h;
                LogicalPoint::new(px(x), px(y))
            })
            .collect();

        let col = ctx.theme.market_color(self.positive);
        let glow = ctx.theme.palette.glow;
        if self.area_fill {
            content
                .layers
                .push(ChartLayer::Mesh(ColoredMesh::area_strip(
                    &pts,
                    h,
                    col.with_opacity(0.16),
                    col.with_opacity(0.0),
                )));
        }
        content.layers.push(ChartLayer::Polyline(
            PolylineLayer::new(pts, px(1.3), col)
                .with_glow(glow.line_width * 0.6, glow.line_alpha * 0.8),
        ));
        content
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let content = self.build_chart(ctx);
        ctx.mount_chart(
            parent,
            content,
            LayoutStyle::default()
                .size(self.width, self.height)
                .flex_shrink(0.0),
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct OhlcBar {
    pub open: f32,
    pub high: f32,
    pub low: f32,
    pub close: f32,
    pub volume: f32,
}

pub struct CandlestickChartView<'a> {
    pub bars: &'a [OhlcBar],
    pub width: LogicalPx,
    pub height: LogicalPx,
    pub show_ema: bool,
    pub show_volume: bool,
}

impl<'a> CandlestickChartView<'a> {
    pub const fn new(bars: &'a [OhlcBar], width: LogicalPx, height: LogicalPx) -> Self {
        Self {
            bars,
            width,
            height,
            show_ema: true,
            show_volume: true,
        }
    }

    pub fn build_chart(&self, ctx: &UiContext<'_>) -> ChartContent {
        let mut content = ChartContent::default();
        if self.bars.is_empty() {
            return content;
        }
        let w = self.width.value().max(40.0);
        let h = self.height.value().max(40.0);
        let pad_l = 8.0;
        let pad_r = 10.0;
        let pad_t = 12.0;
        let pad_b = 10.0;
        let chart_w = (w - pad_l - pad_r).max(16.0);
        let chart_h = (h - pad_t - pad_b).max(16.0);
        let price_h = if self.show_volume {
            chart_h * 0.78
        } else {
            chart_h
        };
        let vol_top = pad_t + price_h + 6.0;
        let vol_h = (chart_h - price_h - 6.0).max(4.0);

        let mut min_p = f32::INFINITY;
        let mut max_p = f32::NEG_INFINITY;
        let mut max_v = 1.0f32;
        for b in self.bars {
            min_p = min_p.min(b.low);
            max_p = max_p.max(b.high);
            max_v = max_v.max(b.volume);
        }
        let p_margin = (max_p - min_p).max(1.0) * 0.08;
        min_p -= p_margin;
        max_p += p_margin;
        let price_to_y = |p: f32| pad_t + (1.0 - (p - min_p) / (max_p - min_p)) * price_h;

        let p = &ctx.theme.palette;
        let glow = p.glow;

        for i in 0..=4 {
            let y = pad_t + (price_h / 4.0) * i as f32;
            content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(pad_l), px(y)),
                    LogicalPoint::new(px(w - pad_r), px(y)),
                ],
                px(1.0),
                p.grid_line,
            )));
        }

        let n = self.bars.len();
        let step = chart_w / n as f32;
        let body_w = (step * 0.62).clamp(2.0, 12.0);

        if self.show_volume {
            let mut vol_bars = Vec::with_capacity(n);
            for (i, b) in self.bars.iter().enumerate() {
                let cx = pad_l + (i as f32 + 0.5) * step;
                let col = ctx.theme.market_color(b.close >= b.open).with_opacity(0.24);
                let vh = (b.volume / max_v) * vol_h;
                let base_y = vol_top + vol_h;
                vol_bars.push(BarInstance::volume_bar(
                    cx,
                    body_w,
                    base_y - vh,
                    base_y,
                    col,
                ));
            }
            content.layers.push(ChartLayer::Bars(vol_bars));
        }

        let compute_ema = |period: usize| -> Vec<LogicalPoint> {
            let k = 2.0 / (period as f32 + 1.0);
            let mut prev = self.bars[0].close;
            self.bars
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    prev = b.close * k + prev * (1.0 - k);
                    LogicalPoint::new(px(pad_l + (i as f32 + 0.5) * step), px(price_to_y(prev)))
                })
                .collect()
        };

        let ema7 = if self.show_ema {
            Some(compute_ema(7))
        } else {
            None
        };
        let ema25 = if self.show_ema {
            Some(compute_ema(25))
        } else {
            None
        };

        if let Some(pts) = &ema7 {
            let s0 = ctx.theme.series_color(0);
            content
                .layers
                .push(ChartLayer::Mesh(ColoredMesh::area_strip(
                    pts,
                    pad_t + price_h,
                    s0.with_opacity(0.09),
                    s0.with_opacity(0.0),
                )));
        }

        let mut candle_bars = Vec::with_capacity(n);
        for (i, b) in self.bars.iter().enumerate() {
            let cx = pad_l + (i as f32 + 0.5) * step;
            let col = ctx.theme.market_color(b.close >= b.open);
            let is_last = i + 1 == n;
            let bar = BarInstance::candle(
                cx,
                body_w,
                price_to_y(b.open),
                price_to_y(b.close),
                price_to_y(b.high),
                price_to_y(b.low),
                col,
            );
            let bar = if is_last {
                bar.with_glow(glow.active_candle_width, glow.active_candle_alpha)
            } else {
                bar.with_glow(glow.candle_width, glow.candle_alpha)
            };
            candle_bars.push(bar);
        }
        content.layers.push(ChartLayer::Bars(candle_bars));

        if let Some(pts) = ema25 {
            content.layers.push(ChartLayer::Polyline(
                PolylineLayer::new(pts, px(1.3), ctx.theme.series_color(1))
                    .with_glow(glow.line_width, glow.line_alpha * 0.85),
            ));
        }
        if let Some(pts) = ema7 {
            content.layers.push(ChartLayer::Polyline(
                PolylineLayer::new(pts, px(1.6), ctx.theme.series_color(0))
                    .with_glow(glow.line_width, glow.line_alpha),
            ));
        }

        if let Some(last) = self.bars.last() {
            let ly = price_to_y(last.close);
            let lx = pad_l + (n as f32 - 0.5) * step;
            let lcol = ctx.theme.market_color(last.close >= last.open);
            content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(pad_l), px(ly)),
                    LogicalPoint::new(px(w - pad_r), px(ly)),
                ],
                px(1.0),
                lcol.with_opacity(0.45),
            )));
            content.layers.push(ChartLayer::Discs(vec![
                DiscInstance::new(LogicalPoint::new(px(lx), px(ly)), 2.8, lcol)
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
            ]));
        }

        content
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let chart = self.build_chart(ctx);
        ctx.mount_chart(
            parent,
            chart,
            LayoutStyle::default().size(self.width, self.height),
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DepthPoint {
    pub offset_norm: f32,
    pub cumulative_norm: f32,
}

pub struct DepthChartView<'a> {
    pub bids: &'a [DepthPoint],
    pub asks: &'a [DepthPoint],
    pub width: LogicalPx,
    pub height: LogicalPx,
}

impl<'a> DepthChartView<'a> {
    pub const fn new(
        bids: &'a [DepthPoint],
        asks: &'a [DepthPoint],
        width: LogicalPx,
        height: LogicalPx,
    ) -> Self {
        Self {
            bids,
            asks,
            width,
            height,
        }
    }

    pub fn build_chart(&self, ctx: &UiContext<'_>) -> ChartContent {
        let mut content = ChartContent::default();
        let w = self.width.value().max(40.0);
        let h = self.height.value().max(32.0);
        let pad_t = 12.0;
        let pad_b = 8.0;
        let mid_x = w * 0.5;
        let half_span = (mid_x - 10.0).max(8.0);
        let base_y = h - pad_b;
        let usable_h = (base_y - pad_t).max(8.0);

        let p = &ctx.theme.palette;
        let glow = p.glow;

        for f in [0.33f32, 0.66] {
            let y = pad_t + usable_h * f;
            content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(6.0), px(y)),
                    LogicalPoint::new(px(w - 6.0), px(y)),
                ],
                px(1.0),
                p.grid_line,
            )));
        }

        let mut emit_side = |pts: &[DepthPoint], dir: f32, positive: bool| {
            if pts.len() < 2 {
                return;
            }
            let mut stepped = Vec::with_capacity(pts.len() * 2);
            for (idx, pt) in pts.iter().enumerate() {
                let x = mid_x + dir * (3.0 + pt.offset_norm.clamp(0.0, 1.0) * half_span);
                let y = base_y - pt.cumulative_norm.clamp(0.0, 1.0) * usable_h;
                if idx > 0 {
                    let prev_y = stepped
                        .last()
                        .map_or(y, |prev: &LogicalPoint| prev.y.value());
                    stepped.push(LogicalPoint::new(px(x), px(prev_y)));
                }
                stepped.push(LogicalPoint::new(px(x), px(y)));
            }
            let col = ctx.theme.market_color(positive);
            content
                .layers
                .push(ChartLayer::Mesh(ColoredMesh::area_strip(
                    &stepped,
                    base_y,
                    col.with_opacity(0.24),
                    col.with_opacity(0.02),
                )));
            content.layers.push(ChartLayer::Polyline(
                PolylineLayer::new(stepped, px(1.5), col)
                    .with_glow(glow.depth_width, glow.depth_alpha),
            ));
        };

        emit_side(self.bids, -1.0, true);
        emit_side(self.asks, 1.0, false);
        content
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let chart = self.build_chart(ctx);
        ctx.mount_chart(
            parent,
            chart,
            LayoutStyle::default().size(self.width, self.height),
        )
    }
}
