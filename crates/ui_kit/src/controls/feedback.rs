use std::{cell::RefCell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    chart::{ChartContent, ChartLayer, DiscInstance, PolylineLayer},
    color::Color,
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::TextStyle,
    tree::{FocusPolicy, NodeId},
};

use crate::{
    controls::{ButtonTone, IconButton},
    kit::{Icon, IconName, UiContext, attach_swatch_motion, wire_click_handler},
    theme::{ControlSize, SurfaceRole, TextRole},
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

pub struct Badge {
    pub label: SmolStr,
    pub tone: BadgeTone,
    pub live_dot: bool,
    pub pulse: bool,
    pub tabular: bool,
}

impl Badge {
    pub fn new(label: impl Into<SmolStr>) -> Self {
        Self {
            label: label.into(),
            tone: BadgeTone::Neutral,
            live_dot: false,
            pulse: false,
            tabular: true,
        }
    }

    pub const fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = tone;
        self
    }

    pub const fn live_dot(mut self, enabled: bool) -> Self {
        self.live_dot = enabled;
        self
    }

    pub const fn pulse(mut self, enabled: bool) -> Self {
        self.pulse = enabled;
        self
    }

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

        let node = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .height(px(18.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .gap(px(4.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(bg)
                .with_radius(ctx.theme.radius.control)
                .with_border(px(1.0), border),
        );

        if self.live_dot {
            let mut chart = ChartContent::default();
            chart.layers.push(ChartLayer::Discs(vec![
                DiscInstance::new(LogicalPoint::new(px(4.0), px(4.0)), 2.5, fg).with_glow(
                    ctx.theme.palette.glow.beacon_width * 0.65,
                    ctx.theme.palette.glow.beacon_alpha,
                ),
            ]));
            let dot = ctx.mount_chart(
                node,
                chart,
                LayoutStyle::default()
                    .size(px(8.0), px(8.0))
                    .flex_shrink(0.0),
            );
            if self.pulse {
                ctx.animate_pulse_opacity(dot, 0.45, 1.0, 1.6);
            }
        }

        let mut ts = TextStyle::default()
            .with_size(px(10.5))
            .with_weight(500)
            .with_color(fg);
        ts.tabular_nums = self.tabular;
        if self.tabular {
            ts.font_family = SmolStr::new_static("monospace");
        }
        ctx.mount_text_styled(node, self.label.clone(), ts, LayoutStyle::default());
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

pub struct AlertBanner {
    pub title: SmolStr,
    pub detail: Option<SmolStr>,
    pub tone: AlertTone,
}

impl AlertBanner {
    pub fn new(title: impl Into<SmolStr>, tone: AlertTone) -> Self {
        Self {
            title: title.into(),
            detail: None,
            tone,
        }
    }

    pub fn detail(mut self, detail: impl Into<SmolStr>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        self.mount_inner(ctx, parent, None)
    }

    pub fn mount_with_close(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_close: impl FnMut() + 'static,
    ) -> NodeId {
        self.mount_inner(ctx, parent, Some(Rc::new(RefCell::new(on_close))))
    }

    fn mount_inner(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_close: Option<Rc<RefCell<dyn FnMut()>>>,
    ) -> NodeId {
        let p = ctx.theme.palette;
        let (fg, bg, icon) = match self.tone {
            AlertTone::Info => (p.info, p.info_soft, IconName::Info),
            AlertTone::Success => (p.market_up, p.market_up_soft, IconName::CheckCircle),
            AlertTone::Warning => (p.warning, p.warning_soft, IconName::AlertTriangle),
            AlertTone::Danger => (p.danger, p.danger_soft, IconName::XCircle),
        };
        let box_node = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(10.0), px(7.0)))
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default()
                .with_background(bg)
                .with_radius(ctx.theme.radius.control)
                .with_border(px(1.0), fg.with_opacity(0.32)),
        );
        ctx.set_a11y(box_node, accesskit::Role::Alert, self.title.clone(), None);
        Icon::new(icon)
            .size(px(14.0))
            .color(fg)
            .mount(ctx, box_node);
        let text_col = ctx.mount_box(
            box_node,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .gap(px(0.0), px(2.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            text_col,
            self.title.clone(),
            TextRole::Label,
            p.text_primary,
            LayoutStyle::default(),
        );
        if let Some(d) = &self.detail {
            ctx.mount_text(
                text_col,
                d.clone(),
                TextRole::Meta,
                p.text_secondary,
                LayoutStyle::default(),
            );
        }
        if let Some(cb) = on_close {
            IconButton::new(IconName::Close, "Dismiss alert")
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(ctx, box_node, move || {
                    (cb.borrow_mut())();
                });
        }
        box_node
    }
}

pub struct ProgressBar {
    pub value: f32,
    pub height: LogicalPx,
    pub tone: BadgeTone,
    pub indeterminate: bool,
}

impl ProgressBar {
    pub const fn new(value: f32) -> Self {
        Self {
            value,
            height: px(4.0),
            tone: BadgeTone::Accent,
            indeterminate: false,
        }
    }

    pub const fn height(mut self, height: LogicalPx) -> Self {
        self.height = height;
        self
    }

    pub const fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = tone;
        self
    }

    pub const fn indeterminate(mut self, indeterminate: bool) -> Self {
        self.indeterminate = indeterminate;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let p = ctx.theme.palette;
        let fill = match self.tone {
            BadgeTone::Up => p.market_up,
            BadgeTone::Down | BadgeTone::Danger => p.market_down,
            BadgeTone::Warning => p.warning,
            BadgeTone::Info => p.info,
            BadgeTone::Neutral | BadgeTone::Accent => p.accent,
        };
        let frac = self.value.clamp(0.0, 1.0);
        let track = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(self.height)
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(p.divider)
                .with_radius(px(2.0)),
        );
        ctx.set_a11y(
            track,
            accesskit::Role::ProgressIndicator,
            SmolStr::new_static("progress"),
            if self.indeterminate {
                Some(SmolStr::new_static("loading"))
            } else {
                Some(format_smolstr!("{:.0}%", frac * 100.0))
            },
        );
        if self.indeterminate {
            let bar = ctx.mount_box(
                track,
                LayoutStyle::default()
                    .width_percent(0.32)
                    .height_percent(1.0),
                VisualStyle::default()
                    .with_background(fill)
                    .with_radius(px(2.0)),
            );
            ctx.window.timeline.start_scalar(
                Some(bar),
                PropertyKind::TranslateX,
                -40.0,
                220.0,
                TransitionCurve::Timed {
                    duration_s: 1.2,
                    easing: Easing::EaseInOut,
                    repeat: RepeatMode::InfinitePingPong,
                },
                0.0,
            );
        } else if frac > 0.001 {
            ctx.mount_box(
                track,
                LayoutStyle::default()
                    .width_percent(frac)
                    .height_percent(1.0),
                VisualStyle::default()
                    .with_background(fill)
                    .with_radius(px(2.0)),
            );
        }
        track
    }
}

pub struct RatioBar {
    pub up_ratio: f32,
    pub height: LogicalPx,
}

impl RatioBar {
    pub const fn new(up_ratio: f32) -> Self {
        Self {
            up_ratio,
            height: px(5.0),
        }
    }

    pub const fn height(mut self, height: LogicalPx) -> Self {
        self.height = height;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let r = self.up_ratio.clamp(0.0, 1.0);
        let track = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(self.height)
                .gap(px(1.5), px(0.0))
                .overflow_hidden(),
            VisualStyle::default().with_radius(px(2.0)),
        );
        if r > 0.001 {
            ctx.mount_box(
                track,
                LayoutStyle::default().height_percent(1.0).flex_grow(r),
                VisualStyle::default().with_background(ctx.theme.palette.market_up),
            );
        }
        if 1.0 - r > 0.001 {
            ctx.mount_box(
                track,
                LayoutStyle::default()
                    .height_percent(1.0)
                    .flex_grow(1.0 - r),
                VisualStyle::default().with_background(ctx.theme.palette.market_down),
            );
        }
        track
    }
}

pub struct Spinner {
    pub size: LogicalPx,
    pub color: Option<Color>,
    pub animated: bool,
}

impl Spinner {
    pub const fn new(size: LogicalPx) -> Self {
        Self {
            size,
            color: None,
            animated: true,
        }
    }

    pub const fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    pub const fn animated(mut self, animated: bool) -> Self {
        self.animated = animated;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let s = self.size.value().max(10.0);
        let col = self.color.unwrap_or(ctx.theme.palette.accent);
        let r = s * 0.36;
        let cx = s * 0.5;
        let cy = s * 0.5;
        let mut pts = Vec::with_capacity(16);
        for i in 0..16 {
            let a = (i as f32 / 15.0) * std::f32::consts::TAU * 0.72;
            pts.push(LogicalPoint::new(
                px(cx + r * a.cos()),
                px(cy + r * a.sin()),
            ));
        }
        let mut chart = ChartContent::default();
        chart.layers.push(ChartLayer::Polyline(
            PolylineLayer::new(pts, px(1.8), col).with_glow(3.0, 0.28),
        ));
        let node = ctx.mount_chart(
            parent,
            chart,
            LayoutStyle::default()
                .size(self.size, self.size)
                .flex_shrink(0.0),
        );
        if self.animated {
            ctx.animate_infinite_spin(node);
        }
        node
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ColorSwatch {
    pub color: Color,
    pub name: &'static str,
}

pub struct ColorPicker {
    pub swatches: Vec<ColorSwatch>,
    pub selected: usize,
}

impl ColorPicker {
    pub fn from_series(ctx: &UiContext<'_>, selected: usize) -> Self {
        let s = ctx.theme.palette.chart_series;
        Self {
            swatches: vec![
                ColorSwatch {
                    color: s[0],
                    name: "Ice Blue",
                },
                ColorSwatch {
                    color: s[1],
                    name: "Amber",
                },
                ColorSwatch {
                    color: s[2],
                    name: "Violet",
                },
                ColorSwatch {
                    color: s[3],
                    name: "Teal",
                },
                ColorSwatch {
                    color: s[4],
                    name: "Rose",
                },
                ColorSwatch {
                    color: s[5],
                    name: "Slate",
                },
                ColorSwatch {
                    color: ctx.theme.palette.market_up,
                    name: "Market Up",
                },
                ColorSwatch {
                    color: ctx.theme.palette.market_down,
                    name: "Market Down",
                },
            ],
            selected,
        }
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, Vec<NodeId>) {
        self.mount_with(ctx, parent, |_| {})
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: impl FnMut(usize) + 'static,
    ) -> (NodeId, Vec<NodeId>) {
        let host = ctx.mount_surface(
            parent,
            SurfaceRole::Content,
            LayoutStyle::default()
                .row()
                .wrap()
                .padding(LogicalEdges::all(px(6.0)))
                .gap(px(6.0), px(6.0)),
        );
        let shared = Rc::new(RefCell::new(on_select));
        let mut nodes = Vec::with_capacity(self.swatches.len());
        for (idx, sw) in self.swatches.iter().enumerate() {
            let active = idx == self.selected;
            let border = if active {
                ctx.theme.palette.text_primary
            } else {
                ctx.theme.palette.divider
            };
            let cell = ctx.mount_box(
                host,
                LayoutStyle::default().size(px(18.0), px(18.0)),
                VisualStyle::default()
                    .with_background(sw.color)
                    .with_radius(ctx.theme.radius.control)
                    .with_border(px(if active { 2.0 } else { 1.0 }), border),
            );
            ctx.set_a11y(
                cell,
                accesskit::Role::Button,
                SmolStr::new_static(sw.name),
                None,
            );
            ctx.set_focusable(cell, FocusPolicy::TabStop);
            ctx.set_cursor(cell, Cursor::Pointer);
            attach_swatch_motion(ctx, cell, false);
            let cb = Rc::clone(&shared);
            wire_click_handler(ctx, cell, false, move || {
                (cb.borrow_mut())(idx);
            });
            nodes.push(cell);
        }
        (host, nodes)
    }
}
