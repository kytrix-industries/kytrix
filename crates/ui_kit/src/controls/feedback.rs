use std::{rc::Rc, sync::Arc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    animation::{Easing, PropertyKind},
    app::Window,
    chart::{ChartContent, ChartLayer, PolylineLayer},
    color::Color,
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    style::VisualStyle,
    tree::{DirtyFlags, NodeId},
};

use crate::{
    kit::{
        context::{UiContext, bg_vis, border_vis, col_g, ls, mono_ts, row_c, row_w},
        icon::{Icon, IconName},
    },
    theme::{TextRole, Theme, clamp01},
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

fn badge_colors(theme: &Theme, tone: BadgeTone) -> (Color, Color, Color) {
    let p = theme.palette;
    match tone {
        BadgeTone::Neutral => (p.text_secondary, p.hover_veil, p.divider),
        BadgeTone::Accent => (p.accent, p.accent_soft, p.accent_border),
        BadgeTone::Up => (p.market_up, p.market_up_soft, p.market_up_border),
        BadgeTone::Down => (p.market_down, p.market_down_soft, p.market_down_border),
        BadgeTone::Warning => (p.warning, p.warning_soft, p.warning.with_opacity(0.32)),
        BadgeTone::Danger => (p.danger, p.danger_soft, p.danger.with_opacity(0.34)),
        BadgeTone::Info => (p.info, p.info_soft, p.info.with_opacity(0.32)),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BadgeHandle {
    root: NodeId,
    dot_node: Option<NodeId>,
    label_node: NodeId,
    tabular: bool,
    tone: BadgeTone,
}

impl BadgeHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn set_content(
        &mut self,
        window: &mut Window,
        label: impl Into<SmolStr>,
        tone: BadgeTone,
        theme: &Theme,
    ) {
        if !window.tree.is_alive(self.root) {
            return;
        }
        let (fg, bg, border) = badge_colors(theme, tone);
        let tone_changed = self.tone != tone;
        self.tone = tone;
        if tone_changed {
            let _ = window.tree.set_visual_style(
                self.root,
                Arc::new(border_vis(bg, theme.radius.control, border)),
            );
            if let Some(dot) = self.dot_node {
                let _ = window
                    .tree
                    .set_visual_style(dot, Arc::new(bg_vis(fg, px(999.0))));
            }
        }
        let next_text = label.into();
        let text_changed = window.texts.set_plain(self.label_node, next_text);
        if tone_changed && let Some(mut c) = window.texts.get(self.label_node).cloned() {
            c.style_override = Some(mono_ts(px(10.5), 500, fg, self.tabular));
            c.version = c.version.wrapping_add(1);
            window.texts.set(self.label_node, c);
        }
        if text_changed {
            window
                .tree
                .mark_dirty(self.label_node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        } else if tone_changed {
            window.tree.mark_dirty(self.label_node, DirtyFlags::PAINT);
        }
    }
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
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> BadgeHandle {
        let (fg, bg, border) = badge_colors(&ctx.theme, self.tone);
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
        let dot_node = self.live_dot.then(|| {
            ctx.box_bg(
                node,
                ls().size(px(6.0), px(6.0)).flex_shrink(0.0),
                fg,
                px(999.0),
            )
        });
        let label_node = ctx.text_plain(
            node,
            self.label.clone(),
            mono_ts(px(10.5), 500, fg, self.tabular),
        );
        BadgeHandle {
            root: node,
            dot_node,
            label_node,
            tabular: self.tabular,
            tone: self.tone,
        }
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

fn alert_spec(theme: &Theme, tone: AlertTone) -> (Color, Color, IconName) {
    let p = theme.palette;
    match tone {
        AlertTone::Info => (p.info, p.info_soft, IconName::Info),
        AlertTone::Success => (p.market_up, p.market_up_soft, IconName::CheckCircle),
        AlertTone::Warning => (p.warning, p.warning_soft, IconName::AlertTriangle),
        AlertTone::Danger => (p.danger, p.danger_soft, IconName::XCircle),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AlertBannerHandle {
    root: NodeId,
    icon_node: NodeId,
    title_node: NodeId,
    detail_node: NodeId,
    tone: AlertTone,
}

impl AlertBannerHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn set_content(
        &mut self,
        window: &mut Window,
        tone: AlertTone,
        title: impl Into<SmolStr>,
        detail: Option<SmolStr>,
        theme: &Theme,
    ) {
        if !window.tree.is_alive(self.root) {
            return;
        }
        let title = title.into();
        if self.tone != tone {
            self.tone = tone;
            let (fg, bg, icon) = alert_spec(theme, tone);
            let _ = window.tree.set_visual_style(
                self.root,
                Arc::new(border_vis(bg, theme.radius.control, fg.with_opacity(0.32))),
            );
            Icon::new(icon)
                .size(px(14.0))
                .color(fg)
                .update_node(window, self.icon_node, fg);
        }
        if let Ok(r) = window.tree.rare_mut(self.root) {
            r.a11y_label = Some(title.clone());
        }
        if window.texts.set_plain(self.title_node, title) {
            window
                .tree
                .mark_dirty(self.title_node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        }
        match detail {
            Some(d) => {
                let _ = window
                    .tree
                    .set_layout_style(self.detail_node, Rc::new(ls()));
                if window.texts.set_plain(self.detail_node, d) {
                    window
                        .tree
                        .mark_dirty(self.detail_node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                }
            }
            None => {
                let _ = window
                    .tree
                    .set_layout_style(self.detail_node, Rc::new(ls().display_none()));
            }
        }
    }
}

widget_struct! {
    pub struct AlertBanner { detail: Option<SmolStr> = None }
    new(title: impl Into<SmolStr> => title: SmolStr = title.into(), tone: AlertTone => tone: AlertTone = tone)
    setters { into_some detail: SmolStr; }
}

impl AlertBanner {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> AlertBannerHandle {
        let p = ctx.theme.palette;
        let (fg, bg, icon) = alert_spec(&ctx.theme, self.tone);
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
        let icon_node = ctx.icon(node, icon, 14.0, fg);
        let col = ctx.mount_box_plain(node, col_g(2.0).flex_grow(1.0));
        let title_node = ctx.text(col, self.title.clone(), TextRole::Label, p.text_primary);
        let (detail_txt, detail_lay) = match &self.detail {
            Some(d) => (d.clone(), ls()),
            None => (SmolStr::new_static(""), ls().display_none()),
        };
        let detail_node = ctx.mount_text(
            col,
            detail_txt,
            TextRole::Meta,
            p.text_secondary,
            detail_lay,
        );
        AlertBannerHandle {
            root: node,
            icon_node,
            title_node,
            detail_node,
            tone: self.tone,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ProgressBarHandle {
    root: NodeId,
    fill_node: NodeId,
    value: f32,
}

impl ProgressBarHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }
    pub const fn value(&self) -> f32 {
        self.value
    }

    pub fn set_value(&mut self, window: &mut Window, value: f32) -> bool {
        let frac = clamp01(value);
        if (self.value - frac).abs() <= 1e-4 || !window.tree.is_alive(self.root) {
            return false;
        }
        self.value = frac;
        if let Ok(r) = window.tree.rare_mut(self.root) {
            r.a11y_value = Some(format_smolstr!("{:.0}%", frac * 100.0));
        }
        let lay = if frac > 0.001 {
            ls().width_percent(frac).height_percent(1.0)
        } else {
            ls().width_percent(0.0).height_percent(1.0).display_none()
        };
        let _ = window.tree.set_layout_style(self.fill_node, Rc::new(lay));
        true
    }
}

widget_struct! {
    pub struct ProgressBar { height: LogicalPx = px(4.0), tone: BadgeTone = BadgeTone::Accent }
    const new(value: f32 => value: f32 = value)
    setters { const height: LogicalPx; const tone: BadgeTone; }
}

impl ProgressBar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> ProgressBarHandle {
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
        let fill_lay = if frac > 0.001 {
            ls().width_percent(frac).height_percent(1.0)
        } else {
            ls().width_percent(0.0).height_percent(1.0).display_none()
        };
        let fill_node = ctx.box_bg(track, fill_lay, fill, px(2.0));
        ProgressBarHandle {
            root: track,
            fill_node,
            value: frac,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RatioBarHandle {
    root: NodeId,
    up_node: NodeId,
    down_node: NodeId,
    up_ratio: f32,
}

impl RatioBarHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn set_ratio(&mut self, window: &mut Window, up_ratio: f32) -> bool {
        let r = clamp01(up_ratio);
        if (self.up_ratio - r).abs() <= 1e-4 || !window.tree.is_alive(self.root) {
            return false;
        }
        self.up_ratio = r;
        let seg_lay = |frac: f32| {
            if frac > 0.001 {
                ls().height_percent(1.0).flex_grow(frac)
            } else {
                ls().height_percent(1.0).display_none()
            }
        };
        let _ = window
            .tree
            .set_layout_style(self.up_node, Rc::new(seg_lay(r)));
        let _ = window
            .tree
            .set_layout_style(self.down_node, Rc::new(seg_lay(1.0 - r)));
        true
    }
}

widget_struct! {
    pub struct RatioBar { height: LogicalPx = px(5.0) }
    const new(up_ratio: f32 => up_ratio: f32 = up_ratio)
    setters { const height: LogicalPx; }
}

impl RatioBar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> RatioBarHandle {
        let r = clamp01(self.up_ratio);
        let track = ctx.mount_box(
            parent,
            row_w(1.5).height(self.height).overflow_hidden(),
            VisualStyle::default().with_radius(px(2.0)),
        );
        let seg_lay = |frac: f32| {
            if frac > 0.001 {
                ls().height_percent(1.0).flex_grow(frac)
            } else {
                ls().height_percent(1.0).display_none()
            }
        };
        let up_node = ctx.mount_box(
            track,
            seg_lay(r),
            VisualStyle::default().with_background(ctx.theme.palette.market_up),
        );
        let down_node = ctx.mount_box(
            track,
            seg_lay(1.0 - r),
            VisualStyle::default().with_background(ctx.theme.palette.market_down),
        );
        RatioBarHandle {
            root: track,
            up_node,
            down_node,
            up_ratio: r,
        }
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
        ctx.window.timeline.start_scalar_phase_locked(
            Some(node),
            PropertyKind::Rotate,
            0.0,
            std::f32::consts::TAU,
            ctx.theme.motion.spinner_period_s,
            Easing::Linear,
        );
        node
    }
}
