use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    color::Color,
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    text::TextAlign,
    tree::NodeId,
};

use crate::{
    controls::{Badge, BadgeTone, Button, ButtonTone, RatioBar},
    finance::{NumericText, PriceDelta},
    kit::{ContentBox, GlassPanel, IconName, UiContext},
    theme::{ControlSize, TextRole},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedStatus {
    Connected { latency_ms: u32, hz: u32 },
    Reconnecting { attempt: u32, max: u32 },
    Stale,
    Disconnected,
}

pub struct FeedStatusPill {
    pub status: FeedStatus,
}

impl FeedStatusPill {
    pub const fn new(status: FeedStatus) -> Self {
        Self { status }
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        match self.status {
            FeedStatus::Connected { latency_ms, hz } => {
                Badge::new(format_smolstr!("WS {latency_ms}ms · {hz}Hz"))
                    .tone(BadgeTone::Up)
                    .live_dot(true)
                    .mount(ctx, parent)
            }
            FeedStatus::Reconnecting { attempt, max } => {
                Badge::new(format_smolstr!("Reconnecting {attempt}/{max}"))
                    .tone(BadgeTone::Warning)
                    .live_dot(true)
                    .mount(ctx, parent)
            }
            FeedStatus::Stale => Badge::new("Stale Feed")
                .tone(BadgeTone::Warning)
                .mount(ctx, parent),
            FeedStatus::Disconnected => Badge::new("Offline")
                .tone(BadgeTone::Danger)
                .mount(ctx, parent),
        }
    }
}

pub struct MetricTile {
    pub label: SmolStr,
    pub value: SmolStr,
    pub unit: Option<SmolStr>,
    pub delta_pct: Option<f64>,
    pub subtitle: Option<SmolStr>,
    pub ratio: Option<f32>,
    pub value_color: Option<Color>,
}

impl MetricTile {
    pub fn new(label: impl Into<SmolStr>, value: impl Into<SmolStr>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            unit: None,
            delta_pct: None,
            subtitle: None,
            ratio: None,
            value_color: None,
        }
    }

    pub fn unit(mut self, unit: impl Into<SmolStr>) -> Self {
        self.unit = Some(unit.into());
        self
    }

    pub const fn delta_pct(mut self, pct: f64) -> Self {
        self.delta_pct = Some(pct);
        self
    }

    pub fn subtitle(mut self, sub: impl Into<SmolStr>) -> Self {
        self.subtitle = Some(sub.into());
        self
    }

    pub const fn ratio(mut self, up_ratio: f32) -> Self {
        self.ratio = Some(up_ratio);
        self
    }

    pub const fn value_color(mut self, col: Color) -> Self {
        self.value_color = Some(col);
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let tile = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .padding(LogicalEdges::xy(px(10.0), px(8.0)))
                    .gap(px(0.0), px(4.0)),
            )
            .mount(ctx, parent);
        ctx.mount_text(
            tile,
            self.label.clone(),
            TextRole::Micro,
            ctx.theme.palette.text_muted,
            LayoutStyle::default(),
        );
        let val_row = ctx.mount_box(
            tile,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );
        let mut nt = NumericText::raw(self.value.clone())
            .role(TextRole::Kpi)
            .align(TextAlign::Start);
        if let Some(c) = self.value_color {
            nt = nt.color(c);
        }
        if let Some(u) = &self.unit {
            nt = nt.unit(u.clone());
        }
        nt.mount(ctx, val_row, LayoutStyle::default());
        if let Some(pct) = self.delta_pct {
            PriceDelta::percent(pct).mount(ctx, val_row);
        }
        if let Some(r) = self.ratio {
            RatioBar::new(r).mount(ctx, tile);
        }
        if let Some(sub) = &self.subtitle {
            ctx.mount_text(
                tile,
                sub.clone(),
                TextRole::Micro,
                ctx.theme.palette.text_secondary,
                LayoutStyle::default(),
            );
        }
        tile
    }
}

#[derive(Clone, Debug)]
pub struct TickerStat {
    pub label: SmolStr,
    pub value: SmolStr,
    pub color: Option<Color>,
}

impl TickerStat {
    pub fn new(label: impl Into<SmolStr>, value: impl Into<SmolStr>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            color: None,
        }
    }

    pub const fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }
}

pub struct TickerStrip {
    pub symbol: SmolStr,
    pub badge: Option<SmolStr>,
    pub price: SmolStr,
    pub delta_pct: f64,
    pub stats: Vec<TickerStat>,
    pub feed: FeedStatus,
}

impl TickerStrip {
    pub fn new(symbol: impl Into<SmolStr>, price: impl Into<SmolStr>, delta_pct: f64) -> Self {
        Self {
            symbol: symbol.into(),
            badge: None,
            price: price.into(),
            delta_pct,
            stats: Vec::new(),
            feed: FeedStatus::Connected {
                latency_ms: 9,
                hz: 144,
            },
        }
    }

    pub fn badge(mut self, badge: impl Into<SmolStr>) -> Self {
        self.badge = Some(badge.into());
        self
    }

    pub fn stats(mut self, stats: Vec<TickerStat>) -> Self {
        self.stats = stats;
        self
    }

    pub const fn feed(mut self, feed: FeedStatus) -> Self {
        self.feed = feed;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let strip = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(44.0))
                    .padding(LogicalEdges::xy(px(10.0), px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(px(12.0), px(0.0)),
            )
            .mount(ctx, parent);

        let left = ctx.mount_box(
            strip,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(14.0), px(0.0)),
            VisualStyle::default(),
        );
        let sym_group = ctx.mount_box(
            left,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );
        Button::new(self.symbol.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .trailing_icon(IconName::ChevronDown)
            .tabular(true)
            .mount(ctx, sym_group);
        if let Some(b) = &self.badge {
            Badge::new(b.clone())
                .tone(BadgeTone::Neutral)
                .mount(ctx, sym_group);
        }

        let price_group = ctx.mount_box(
            left,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        let positive = self.delta_pct >= 0.0;
        NumericText::raw(self.price.clone())
            .role(TextRole::Kpi)
            .color(ctx.theme.market_color(positive))
            .align(TextAlign::Start)
            .mount(ctx, price_group, LayoutStyle::default());
        PriceDelta::percent(self.delta_pct).mount(ctx, price_group);

        for stat in &self.stats {
            let col = ctx.mount_box(
                left,
                LayoutStyle::default().column().gap(px(0.0), px(1.0)),
                VisualStyle::default(),
            );
            ctx.mount_text(
                col,
                stat.label.clone(),
                TextRole::Micro,
                ctx.theme.palette.text_muted,
                LayoutStyle::default(),
            );
            NumericText::raw(stat.value.clone())
                .role(TextRole::Micro)
                .color(stat.color.unwrap_or(ctx.theme.palette.text_primary))
                .align(TextAlign::Start)
                .mount(ctx, col, LayoutStyle::default());
        }

        let right = ctx.mount_box(
            strip,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );
        FeedStatusPill::new(self.feed).mount(ctx, right);
        Button::new("⌘K")
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Terminal)
            .mount(ctx, right);
        strip
    }
}
