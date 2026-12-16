use crate::{
    app::Window,
    chart::{BarInstance, ChartContent},
    kit::context::{UiContext, ls},
    theme::{IconSize, Theme},
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarketModeGlyphKind {
    OrderBookBoth,
    StreamUnified,
    StreamSplit,
    UpOnly,
    DownOnly,
}

#[derive(Clone, Copy, Debug)]
pub struct MarketModeGlyph {
    kind: MarketModeGlyphKind,
    active: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct MarketModeGlyphHandle {
    node: NodeId,
    kind: MarketModeGlyphKind,
    active: bool,
}

const Y_RANGES: [(f32, f32); 4] = [(1.0, 3.0), (5.0, 7.0), (9.0, 11.0), (13.0, 15.0)];

fn build_chart(theme: &Theme, kind: MarketModeGlyphKind, active: bool) -> ChartContent {
    let alpha = if active { 1.0 } else { 0.65 };
    let up = theme.market_color(true).with_opacity(alpha);
    let down = theme.market_color(false).with_opacity(alpha);
    let neutral = if active {
        theme.palette.text_secondary
    } else {
        theme.palette.text_dim
    };
    let ((lx, lw), (rx, rw)) = match kind {
        MarketModeGlyphKind::StreamSplit => ((4.0, 6.0), (12.0, 6.0)),
        _ => ((3.5, 5.0), (11.5, 7.0)),
    };
    let mut bars = Vec::with_capacity(8);
    for (row, &(y0, y1)) in Y_RANGES.iter().enumerate() {
        let (left_col, right_col) = match kind {
            MarketModeGlyphKind::OrderBookBoth => (if row < 2 { down } else { up }, neutral),
            MarketModeGlyphKind::StreamUnified => (if row % 2 == 0 { up } else { down }, neutral),
            MarketModeGlyphKind::StreamSplit => (up, down),
            MarketModeGlyphKind::UpOnly => (up, neutral),
            MarketModeGlyphKind::DownOnly => (down, neutral),
        };
        bars.push(BarInstance::volume_bar(lx, lw, y0, y1, left_col));
        bars.push(BarInstance::volume_bar(rx, rw, y0, y1, right_col));
    }
    let mut chart = ChartContent::new();
    chart.push_bars(bars);
    chart
}

impl MarketModeGlyph {
    pub const fn new(kind: MarketModeGlyphKind) -> Self {
        Self {
            kind,
            active: false,
        }
    }

    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> MarketModeGlyphHandle {
        let icon_px = IconSize::Sm.px();
        let node = ctx.mount_chart(
            parent,
            build_chart(&ctx.theme, self.kind, self.active),
            ls().size(icon_px, icon_px).flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(node, true);
        ctx.set_a11y_hidden(node, true);
        MarketModeGlyphHandle {
            node,
            kind: self.kind,
            active: self.active,
        }
    }
}

impl MarketModeGlyphHandle {
    pub const fn node(&self) -> NodeId {
        self.node
    }

    pub const fn kind(&self) -> MarketModeGlyphKind {
        self.kind
    }

    pub const fn active(&self) -> bool {
        self.active
    }

    pub fn sync(&mut self, window: &mut Window, theme: &Theme, active: bool) -> bool {
        if !window.is_alive(self.node) {
            return false;
        }
        self.active = active;
        window.set_chart(self.node, build_chart(theme, self.kind, active));
        true
    }
}
