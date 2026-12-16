use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::{SmolStr, format_smolstr};
use taffy::style::LengthPercentageAuto;

use crate::{
    animation::{Easing, PropertyKind},
    app::Window,
    chart::{ChartContent, ChartLayer, PolylineLayer},
    color::Color,
    interaction::{EventPhase, OverlayLayer, Propagation},
    kit::{
        context::{UiContext, bg_vis, border_vis, col_g, ls, row_c, row_w},
        icon::{Icon, IconName},
        interactive::{OverlayDirection, OverlayTransition, is_activate},
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    theme::{IconSize, OverlaySurfaceRole, TextRole, Theme, clamp01},
    tree::{FocusPolicy, NodeId},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BadgeTone {
    #[default]
    Neutral,
    Accent,
    Success,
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
        BadgeTone::Success => (p.success, p.success_soft, p.success_border),
        BadgeTone::Up => (p.market_up, p.market_up_soft, p.market_up_border),
        BadgeTone::Down => (p.market_down, p.market_down_soft, p.market_down_border),
        BadgeTone::Warning => (p.warning, p.warning_soft, p.warning_border),
        BadgeTone::Danger => (p.danger, p.danger_soft, p.danger_border),
        BadgeTone::Info => (p.info, p.info_soft, p.info_border),
    }
}

fn badge_text_style(theme: &Theme, fg: Color, tabular: bool) -> crate::text::shaper::TextStyle {
    let ts = theme.text_style(TextRole::CompactLabel, fg);
    if tabular { ts.tabular() } else { ts }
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

    pub const fn tone(&self) -> BadgeTone {
        self.tone
    }

    pub fn set_content(
        &mut self,
        window: &mut Window,
        label: impl Into<SmolStr>,
        tone: BadgeTone,
        theme: &Theme,
    ) {
        self.set_content_inner(window, label.into(), tone, theme);
    }

    fn set_content_inner(
        &mut self,
        window: &mut Window,
        next_text: SmolStr,
        tone: BadgeTone,
        theme: &Theme,
    ) {
        if !window.is_alive(self.root) {
            return;
        }
        let (fg, bg, border) = badge_colors(theme, tone);
        let tone_changed = self.tone != tone;
        self.tone = tone;
        if tone_changed {
            let _ = window.set_visual_style(self.root, border_vis(bg, theme.radius.base, border));
            if let Some(dot) = self.dot_node {
                let _ = window.set_visual_style(dot, bg_vis(fg, theme.radius.pill));
            }
        }
        let _ = window.set_text(self.label_node, next_text);
        if tone_changed {
            let mut c = window
                .text_content(self.label_node)
                .cloned()
                .expect("badge label");
            c.style_override = Some(badge_text_style(theme, fg, self.tabular));
            c.version = c.version.wrapping_add(1);
            window.set_text_content(self.label_node, c);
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
        const tabular: bool;
    }
}

impl Badge {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> BadgeHandle {
        let (fg, bg, border) = badge_colors(&ctx.theme, self.tone);
        let node = ctx.box_bordered(
            parent,
            row_c(ctx.theme.spacing.xs.0)
                .height(px(20.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .flex_shrink(0.0),
            bg,
            ctx.theme.radius.base,
            border,
        );
        let dot_node = self.live_dot.then(|| {
            ctx.box_bg(
                node,
                ls().size(px(6.0), px(6.0)).flex_shrink(0.0),
                fg,
                ctx.theme.radius.pill,
            )
        });
        let label_node = ctx.text_plain(
            node,
            self.label.clone(),
            badge_text_style(&ctx.theme, fg, self.tabular),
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

fn alert_spec(theme: &Theme, tone: AlertTone) -> (Color, Color, Color, IconName) {
    let p = theme.palette;
    match tone {
        AlertTone::Info => (p.info, p.info_soft, p.info_border, IconName::Info),
        AlertTone::Success => (
            p.success,
            p.success_soft,
            p.success_border,
            IconName::CheckCircle,
        ),
        AlertTone::Warning => (
            p.warning,
            p.warning_soft,
            p.warning_border,
            IconName::AlertTriangle,
        ),
        AlertTone::Danger => (p.danger, p.danger_soft, p.danger_border, IconName::XCircle),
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

    pub const fn tone(&self) -> AlertTone {
        self.tone
    }

    pub fn set_content(
        &mut self,
        window: &mut Window,
        tone: AlertTone,
        title: impl Into<SmolStr>,
        detail: Option<SmolStr>,
        theme: &Theme,
    ) {
        self.set_content_inner(window, tone, title.into(), detail, theme);
    }

    fn set_content_inner(
        &mut self,
        window: &mut Window,
        tone: AlertTone,
        title: SmolStr,
        detail: Option<SmolStr>,
        theme: &Theme,
    ) {
        if !window.is_alive(self.root) {
            return;
        }
        if self.tone != tone {
            self.tone = tone;
            let (fg, bg, border, icon) = alert_spec(theme, tone);
            let _ = window.set_visual_style(self.root, border_vis(bg, theme.radius.base, border));
            Icon::new(icon)
                .icon_size(IconSize::Sm)
                .color(fg)
                .update_node(window, self.icon_node, fg);
        }
        window.set_a11y_label(self.root, title.clone());
        let _ = window.set_text(self.title_node, title);
        match detail {
            Some(d) => {
                let _ = window.set_layout_style(self.detail_node, ls());
                let _ = window.set_text(self.detail_node, d);
            }
            None => {
                let _ = window.set_layout_style(self.detail_node, ls().display_none());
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
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let (fg, bg, border, icon) = alert_spec(&ctx.theme, self.tone);
        let node = ctx.box_bordered(
            parent,
            row_c(sp.sm.0)
                .width_percent(1.0)
                .padding(LogicalEdges::xy(sp.md, sp.sm)),
            bg,
            ctx.theme.radius.base,
            border,
        );
        ctx.set_a11y(node, accesskit::Role::Alert, self.title.clone(), None);
        let icon_node = ctx.icon(node, icon, IconSize::Sm.px().0, fg);
        let col = ctx.mount_box_plain(node, col_g(sp.xxs.0).flex_grow(1.0).min_width(px(0.0)));
        let title_node = ctx.text(
            col,
            self.title.clone(),
            TextRole::ControlLabel,
            p.text_primary,
        );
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
        if (self.value - frac).abs() <= 1e-4 || !window.is_alive(self.root) {
            return false;
        }
        self.value = frac;
        window.set_a11y_value(self.root, Some(format_smolstr!("{:.0}%", frac * 100.0)));
        window.set_a11y_numeric(self.root, Some((f64::from(frac) * 100.0, 0.0, 100.0)));
        let lay = if frac > 0.001 {
            ls().width_percent(frac).height_percent(1.0)
        } else {
            ls().width_percent(0.0).height_percent(1.0).display_none()
        };
        let _ = window.set_layout_style(self.fill_node, lay);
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
        let (p, r) = (ctx.theme.palette, ctx.theme.radius.base);
        let fill = match self.tone {
            BadgeTone::Success => p.success,
            BadgeTone::Danger => p.danger,
            BadgeTone::Up => p.market_up,
            BadgeTone::Down => p.market_down,
            BadgeTone::Warning => p.warning,
            BadgeTone::Info => p.info,
            BadgeTone::Neutral | BadgeTone::Accent => p.accent,
        };
        let frac = clamp01(self.value);
        let track = ctx.box_bg(
            parent,
            row_w(0.0).height(self.height).overflow_hidden(),
            p.divider,
            r,
        );
        ctx.set_a11y(
            track,
            accesskit::Role::ProgressIndicator,
            "progress",
            Some(format_smolstr!("{:.0}%", frac * 100.0)),
        );
        ctx.set_a11y_numeric(track, Some((f64::from(frac) * 100.0, 0.0, 100.0)));
        let fill_lay = if frac > 0.001 {
            ls().width_percent(frac).height_percent(1.0)
        } else {
            ls().width_percent(0.0).height_percent(1.0).display_none()
        };
        let fill_node = ctx.box_bg(track, fill_lay, fill, r);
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

    pub const fn up_ratio(&self) -> f32 {
        self.up_ratio
    }

    pub fn set_ratio(&mut self, window: &mut Window, up_ratio: f32) -> bool {
        let r = clamp01(up_ratio);
        if (self.up_ratio - r).abs() <= 1e-4 || !window.is_alive(self.root) {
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
        let _ = window.set_layout_style(self.up_node, seg_lay(r));
        let _ = window.set_layout_style(self.down_node, seg_lay(1.0 - r));
        true
    }
}

widget_struct! {
    pub struct RatioBar { height: LogicalPx = px(4.0) }
    const new(up_ratio: f32 => up_ratio: f32 = up_ratio)
    setters { const height: LogicalPx; }
}

impl RatioBar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> RatioBarHandle {
        let r = clamp01(self.up_ratio);
        let track = ctx.mount_box(
            parent,
            row_w(2.0).height(self.height).overflow_hidden(),
            VisualStyle::default().with_radius(ctx.theme.radius.base),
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
        ctx.window.animate_scalar_phase_locked(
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

widget_struct! {
    pub struct BrandLoader {}
    const new(size: LogicalPx => size: LogicalPx = size)
    setters {}
}

impl BrandLoader {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let sz = px(self.size.0.max(16.0));
        let node = ctx.mount_brand_loader(parent, ls().size(sz, sz).flex_shrink(0.0));
        ctx.set_a11y(node, accesskit::Role::ProgressIndicator, "loading", None);
        ctx.window.animate_scalar_phase_locked(
            Some(node),
            PropertyKind::CustomScalar,
            0.0,
            1.0,
            ctx.theme.motion.brand_loader_period_s,
            Easing::Linear,
        );
        node
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastTone {
    #[default]
    Info,
    Success,
    Warning,
    Danger,
}

fn toast_spec(theme: &Theme, tone: ToastTone) -> (Color, IconName) {
    let p = theme.palette;
    match tone {
        ToastTone::Info => (p.info, IconName::Info),
        ToastTone::Success => (p.success, IconName::CheckCircle),
        ToastTone::Warning => (p.warning, IconName::AlertTriangle),
        ToastTone::Danger => (p.danger, IconName::XCircle),
    }
}

widget_struct! {
    #[derive(Clone, Debug, PartialEq)]
    pub struct ToastItem {
        id: u64 = 0,
        detail: Option<SmolStr> = None,
        duration_s: f64 = 4.0,
    }
    new(tone: ToastTone => tone: ToastTone = tone, title: impl Into<SmolStr> => title: SmolStr = title.into())
    setters {
        const id: u64;
        into_some detail: SmolStr;
        const duration_s: f64;
    }
}

#[derive(Clone, Copy, Debug)]
struct ToastEntry {
    id: u64,
    node: NodeId,
    expires_at_s: Option<f64>,
}

const MAX_VISIBLE_TOASTS: usize = 3;

#[derive(Clone)]
pub struct ToastHost {
    root: NodeId,
    entries: Rc<RefCell<Vec<ToastEntry>>>,
    next_id: Rc<Cell<u64>>,
}

impl ToastHost {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn len(&self) -> usize {
        self.entries.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.borrow().is_empty()
    }

    pub fn mount(ctx: &mut UiContext<'_>) -> Self {
        let sp = ctx.theme.spacing;
        let mut wrap_lay = LayoutStyle::default()
            .absolute()
            .column()
            .width_percent(1.0)
            .align_center();
        wrap_lay.taffy.inset.left = LengthPercentageAuto::length(0.0);
        wrap_lay.taffy.inset.right = LengthPercentageAuto::length(0.0);
        wrap_lay.taffy.inset.top =
            LengthPercentageAuto::length(ctx.theme.chrome.titlebar.0 + sp.sm.0);
        let wrapper = ctx.mount_in_portal(OverlayLayer::Toast, wrap_lay, VisualStyle::default());
        ctx.set_pointer_transparent(wrapper);
        let stack_lay = LayoutStyle::default()
            .column_reverse()
            .width(px(320.0))
            .gap(px(0.0), sp.xs);
        let root = ctx.mount_box_plain(wrapper, stack_lay);
        ctx.set_pointer_transparent(root);
        Self {
            root,
            entries: Rc::new(RefCell::new(Vec::new())),
            next_id: Rc::new(Cell::new(1)),
        }
    }

    pub fn push(&mut self, window: &mut Window, item: ToastItem, theme: &Arc<Theme>) -> u64 {
        if !window.is_alive(self.root) {
            return 0;
        }
        let id = if item.id != 0 {
            item.id
        } else {
            let cur = self.next_id.get();
            self.next_id.set(cur.wrapping_add(1).max(1));
            cur
        };
        while self.entries.borrow().len() >= MAX_VISIBLE_TOASTS {
            let oldest = self.entries.borrow_mut().remove(0);
            OverlayTransition::animate_exit_and_remove(
                window,
                oldest.node,
                theme,
                OverlayDirection::FromTop,
            );
        }
        let now_s = window.clock_s();
        let expires_at_s = (item.duration_s.is_finite() && item.duration_s > 0.0)
            .then_some(now_s + item.duration_s);
        let sp = theme.spacing;
        let p = theme.palette;
        let (fg, icon) = toast_spec(theme, item.tone);
        let card_vis = theme.overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
        let card = {
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            let card = ctx.mount_box(
                self.root,
                row_c(sp.sm.0)
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(sp.md, sp.sm)),
                card_vis,
            );
            ctx.set_a11y(card, accesskit::Role::Status, item.title.clone(), None);
            ctx.box_bg(
                card,
                ls().width(px(3.0)).height(px(20.0)).flex_shrink(0.0),
                fg,
                theme.radius.pill,
            );
            ctx.icon(card, icon, IconSize::Sm.px().0, fg);
            let col = ctx.mount_box_plain(card, col_g(sp.xxs.0).flex_grow(1.0).min_width(px(0.0)));
            ctx.text(
                col,
                item.title.clone(),
                TextRole::ControlLabel,
                p.text_primary,
            );
            if let Some(detail) = &item.detail {
                ctx.text(col, detail.clone(), TextRole::Meta, p.text_secondary);
            }
            let close_btn = ctx.mount_box(
                card,
                row_c(0.0)
                    .size(px(20.0), px(20.0))
                    .justify_center()
                    .flex_shrink(0.0),
                VisualStyle::default().with_radius(theme.radius.base),
            );
            ctx.set_a11y(
                close_btn,
                accesskit::Role::Button,
                "Dismiss notification",
                None,
            );
            ctx.set_focusable(close_btn, FocusPolicy::None);
            ctx.set_cursor(close_btn, Cursor::Pointer);
            let close_ic = ctx.icon(
                close_btn,
                IconName::Close,
                IconSize::Xs.px().0,
                p.text_muted,
            );
            ctx.set_pointer_transparent(close_ic);
            let entries_ref = Rc::clone(&self.entries);
            let th_ref = Arc::clone(theme);
            ctx.window
                .on_event(close_btn, EventPhase::Target, move |ev, win| {
                    if is_activate(&ev.event) {
                        remove_toast_entry(&entries_ref, win, id, &th_ref);
                        Propagation::Stop
                    } else {
                        Propagation::Continue
                    }
                });
            OverlayTransition::animate_enter(&mut ctx, card, OverlayDirection::FromTop);
            card
        };
        self.entries.borrow_mut().push(ToastEntry {
            id,
            node: card,
            expires_at_s,
        });
        id
    }

    pub fn dismiss(&mut self, window: &mut Window, id: u64, theme: &Theme) -> bool {
        remove_toast_entry(&self.entries, window, id, theme)
    }

    pub fn tick(&mut self, window: &mut Window, now_s: f64, theme: &Theme) {
        let expired: Vec<ToastEntry> = {
            let mut list = self.entries.borrow_mut();
            let mut out = Vec::new();
            list.retain(|e| {
                let exp = e.expires_at_s.is_some_and(|t| now_s >= t) || !window.is_alive(e.node);
                if exp {
                    out.push(*e);
                }
                !exp
            });
            out
        };
        for e in expired {
            OverlayTransition::animate_exit_and_remove(
                window,
                e.node,
                theme,
                OverlayDirection::FromTop,
            );
        }
    }

    pub fn clear(&mut self, window: &mut Window, theme: &Theme) {
        let old = std::mem::take(&mut *self.entries.borrow_mut());
        for e in old {
            OverlayTransition::animate_exit_and_remove(
                window,
                e.node,
                theme,
                OverlayDirection::FromTop,
            );
        }
    }
}

fn remove_toast_entry(
    entries: &Rc<RefCell<Vec<ToastEntry>>>,
    window: &mut Window,
    id: u64,
    theme: &Theme,
) -> bool {
    let pos = entries.borrow().iter().position(|e| e.id == id);
    let Some(idx) = pos else {
        return false;
    };
    let entry = entries.borrow_mut().remove(idx);
    OverlayTransition::animate_exit_and_remove(
        window,
        entry.node,
        theme,
        OverlayDirection::FromTop,
    );
    true
}
