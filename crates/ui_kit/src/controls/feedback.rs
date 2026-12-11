use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    chart::{ChartContent, ChartLayer, PolylineLayer},
    color::Color,
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    style::VisualStyle,
    tree::NodeId,
};

use crate::{
    kit::{
        context::{UiContext, col_g, ls, mono_ts, row_c, row_w},
        icon::IconName,
    },
    theme::{TextRole, clamp01},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BadgeTone {
    #[default]
    Neutral,
    Accent,
    Up,
    Down,
    Warning,
    Danger,
    Info,
}

widget_struct! {
    pub struct Badge {
        tone: BadgeTone = BadgeTone::Neutral,
        live_dot: bool = false,
        tabular: bool = true,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        const tone: BadgeTone;
        const live_dot: bool;
    }
}

impl Badge {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let p = ctx.theme.palette;
        let (fg, bg, border) = match self.tone {
            BadgeTone::Neutral => (p.text_secondary, p.hover_veil, p.divider),
            BadgeTone::Accent => (p.accent, p.accent_soft, p.accent_border),
            BadgeTone::Up => (p.market_up, p.market_up_soft, p.market_up_border),
            BadgeTone::Down => (p.market_down, p.market_down_soft, p.market_down_border),
            BadgeTone::Warning => (p.warning, p.warning_soft, p.warning.with_opacity(0.32)),
            BadgeTone::Danger => (p.danger, p.danger_soft, p.danger.with_opacity(0.34)),
            BadgeTone::Info => (p.info, p.info_soft, p.info.with_opacity(0.32)),
        };
        let node = ctx.box_bordered(
            parent,
            row_c(4.0)
                .height(px(18.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .flex_shrink(0.0),
            bg,
            ctx.theme.radius.control,
            border,
        );
        if self.live_dot {
            ctx.box_bg(
                node,
                ls().size(px(6.0), px(6.0)).flex_shrink(0.0),
                fg,
                px(999.0),
            );
        }
        ctx.text_plain(
            node,
            self.label.clone(),
            mono_ts(px(10.5), 500, fg, self.tabular),
        );
        node
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlertTone {
    #[default]
    Info,
    Success,
    Warning,
    Danger,
}

widget_struct! {
    pub struct AlertBanner { detail: Option<SmolStr> = None }
    new(title: impl Into<SmolStr> => title: SmolStr = title.into(), tone: AlertTone => tone: AlertTone = tone)
    setters { into_some detail: SmolStr; }
}

impl AlertBanner {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let p = ctx.theme.palette;
        let (fg, bg, icon) = match self.tone {
            AlertTone::Info => (p.info, p.info_soft, IconName::Info),
            AlertTone::Success => (p.market_up, p.market_up_soft, IconName::CheckCircle),
            AlertTone::Warning => (p.warning, p.warning_soft, IconName::AlertTriangle),
            AlertTone::Danger => (p.danger, p.danger_soft, IconName::XCircle),
        };
        let node = ctx.box_bordered(
            parent,
            row_c(8.0)
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(10.0), px(7.0))),
            bg,
            ctx.theme.radius.control,
            fg.with_opacity(0.32),
        );
        ctx.set_a11y(node, accesskit::Role::Alert, self.title.clone(), None);
        ctx.icon(node, icon, 14.0, fg);
        let col = ctx.mount_box_plain(node, col_g(2.0).flex_grow(1.0));
        ctx.text(col, self.title.clone(), TextRole::Label, p.text_primary);
        if let Some(d) = &self.detail {
            ctx.text(col, d.clone(), TextRole::Meta, p.text_secondary);
        }
        node
    }
}

widget_struct! {
    pub struct ProgressBar { height: LogicalPx = px(4.0), tone: BadgeTone = BadgeTone::Accent }
    const new(value: f32 => value: f32 = value)
    setters { const height: LogicalPx; const tone: BadgeTone; }
}

impl ProgressBar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let p = ctx.theme.palette;
        let fill = match self.tone {
            BadgeTone::Up => p.market_up,
            BadgeTone::Down | BadgeTone::Danger => p.market_down,
            BadgeTone::Warning => p.warning,
            BadgeTone::Info => p.info,
            BadgeTone::Neutral | BadgeTone::Accent => p.accent,
        };
        let frac = clamp01(self.value);
        let track = ctx.box_bg(
            parent,
            row_w(0.0).height(self.height).overflow_hidden(),
            p.divider,
            px(2.0),
        );
        ctx.set_a11y(
            track,
            accesskit::Role::ProgressIndicator,
            "progress",
            Some(format_smolstr!("{:.0}%", frac * 100.0)),
        );
        if frac > 0.001 {
            ctx.box_bg(
                track,
                ls().width_percent(frac).height_percent(1.0),
                fill,
                px(2.0),
            );
        }
        track
    }
}

widget_struct! {
    pub struct RatioBar { height: LogicalPx = px(5.0) }
    const new(up_ratio: f32 => up_ratio: f32 = up_ratio)
    setters { const height: LogicalPx; }
}

impl RatioBar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let r = clamp01(self.up_ratio);
        let track = ctx.mount_box(
            parent,
            row_w(1.5).height(self.height).overflow_hidden(),
            VisualStyle::default().with_radius(px(2.0)),
        );
        for (frac, col) in [
            (r, ctx.theme.palette.market_up),
            (1.0 - r, ctx.theme.palette.market_down),
        ] {
            if frac > 0.001 {
                ctx.mount_box(
                    track,
                    ls().height_percent(1.0).flex_grow(frac),
                    VisualStyle::default().with_background(col),
                );
            }
        }
        track
    }
}

widget_struct! {
    pub struct Spinner { color: Option<Color> = None }
    const new(size: LogicalPx => size: LogicalPx = size)
    setters { const_some color: Color; }
}

impl Spinner {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let s = self.size.0.max(10.0);
        let (r, c) = (s * 0.36, s * 0.5);
        let pts = (0..16)
            .map(|i| {
                let (sa, ca) = ((i as f32 / 15.0) * std::f32::consts::TAU * 0.72).sin_cos();
                LogicalPoint::new(px(c + r * ca), px(c + r * sa))
            })
            .collect();
        let mut chart = ChartContent::default();
        chart.layers.push(ChartLayer::Polyline(
            PolylineLayer::new(pts, px(1.8), self.color.unwrap_or(ctx.theme.palette.accent))
                .with_glow(3.0, 0.28),
        ));
        let node = ctx.mount_chart(
            parent,
            chart,
            ls().size(self.size, self.size).flex_shrink(0.0),
        );
        ctx.window.timeline.start_scalar(
            Some(node),
            PropertyKind::Rotate,
            0.0,
            std::f32::consts::TAU,
            TransitionCurve::Timed {
                duration_s: ctx.theme.motion.spinner_period_s,
                easing: Easing::Linear,
                repeat: RepeatMode::Infinite,
            },
            0.0,
        );
        node
    }
}
