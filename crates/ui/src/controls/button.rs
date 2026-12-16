use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;

use crate::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    color::Color,
    controls::feedback::Spinner,
    interaction::{EventPhase, Propagation},
    kit::{
        context::{UiContext, bg_vis, border_vis, ls, row_c},
        icon::{Icon, IconName},
        interactive::{
            attach_button_motion, build_button_state_style, is_activate, wire_roving_keys,
        },
    },
    math::{LogicalEdges, LogicalPx, px},
    style::{
        Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, StateStyleTarget,
        VisualStyle,
    },
    theme::{ControlSize, SurfaceRole, Theme},
    tree::{FocusPolicy, NodeId},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ButtonTone {
    Primary,
    #[default]
    Default,
    Secondary,
    Ghost,
    Buy,
    Sell,
    Danger,
}

fn resolve_visual(theme: &Theme, tone: ButtonTone, active: bool) -> (VisualStyle, Color) {
    let (p, r) = (&theme.palette, theme.radius.base);
    let b = |bg, bc| border_vis(bg, r, bc);
    match tone {
        ButtonTone::Primary => (bg_vis(p.accent, r), p.on_accent),
        ButtonTone::Default => (theme.surface_visual(SurfaceRole::Control), p.text_primary),
        ButtonTone::Secondary => (b(p.control_subtle, p.border_subtle), p.text_primary),
        ButtonTone::Ghost if active => (b(p.accent_soft, p.accent_border), p.accent),
        ButtonTone::Ghost => (bg_vis(Color::TRANSPARENT, r), p.text_secondary),
        ButtonTone::Buy => (b(p.market_up_soft, p.market_up_border), p.market_up),
        ButtonTone::Sell => (b(p.market_down_soft, p.market_down_border), p.market_down),
        ButtonTone::Danger => (b(p.danger_soft, p.danger_border), p.danger),
    }
}

fn rest_border_of(vis: &VisualStyle) -> Option<Color> {
    (vis.border.width.0 > 0.0 && !vis.border.color.is_transparent()).then_some(vis.border.color)
}

fn button_text_style(
    theme: &Theme,
    size: ControlSize,
    tone: ButtonTone,
    fg: Color,
    tabular: bool,
) -> crate::text::shaper::TextStyle {
    let mut ts = theme.text_style(size.text_role(), fg);
    if matches!(
        tone,
        ButtonTone::Primary | ButtonTone::Buy | ButtonTone::Sell
    ) {
        ts.font_weight = 600;
    }
    if tabular {
        ts = ts.tabular();
    }
    ts
}

fn wire_gated_click(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    blocked: Rc<Cell<bool>>,
    on_click: Box<dyn FnMut()>,
) {
    let cb: Rc<RefCell<dyn FnMut()>> = Rc::new(RefCell::new(on_click));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let cb = Rc::clone(&cb);
        let blocked = Rc::clone(&blocked);
        ctx.window.on_event(node, phase, move |ev, _| {
            if is_activate(&ev.event) {
                if blocked.get() {
                    return Propagation::Stop;
                }
                (cb.borrow_mut())();
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    }
}

fn apply_button_interactivity(
    window: &mut Window,
    theme: &Theme,
    node: NodeId,
    rest_bg: Color,
    rest_b: Option<Color>,
    vis: VisualStyle,
    disabled: bool,
    cursor: Cursor,
) {
    let vis = if disabled {
        vis.with_opacity(0.50)
    } else {
        vis
    };
    let _ = window.set_visual_style(node, vis);
    window.set_focus_policy(
        node,
        if disabled {
            FocusPolicy::None
        } else {
            FocusPolicy::TabStop
        },
    );
    let _ = window.merge_inherited_patch(
        node,
        InheritedPatch {
            cursor: InheritValue::Value(if disabled { Cursor::NotAllowed } else { cursor }),
            enabled: InheritValue::Value(!disabled),
            pointer_events: InheritValue::Value(!disabled),
            ..Default::default()
        },
    );
    if disabled {
        window.set_state_style(node, NodeStateStyle::default());
    } else {
        window.set_state_style(node, build_button_state_style(theme, rest_bg, rest_b));
    }
}

fn sync_spinner_slot(
    window: &mut Window,
    theme: &Theme,
    slot: NodeId,
    loading: bool,
    size: LogicalPx,
    color: Color,
) {
    if loading {
        window.clear_children(slot);
        let mut ctx = UiContext::new(window, Arc::new(theme.clone()));
        let sp = Spinner::new(size).color(color).mount(&mut ctx, slot);
        ctx.set_pointer_transparent(sp);
    } else if window.first_child(slot).is_some() {
        window.clear_children(slot);
    }
}

fn mount_shell(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    label: SmolStr,
    tone: ButtonTone,
    active: bool,
    blocked: &Rc<Cell<bool>>,
    on_click: Option<Box<dyn FnMut()>>,
) -> (NodeId, Color) {
    let is_blocked = blocked.get();
    let (mut vis, fg) = resolve_visual(&ctx.theme, tone, active);
    let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
    if is_blocked {
        vis = vis.with_opacity(0.50);
    }
    let node = ctx.mount_box(parent, layout, vis);
    ctx.configure_interactive(
        node,
        accesskit::Role::Button,
        label,
        None,
        is_blocked,
        Cursor::Pointer,
    );
    attach_button_motion(ctx, node, rest_bg, rest_b, is_blocked);
    if let Some(cb) = on_click {
        wire_gated_click(ctx, node, Rc::clone(blocked), cb);
    }
    (node, fg)
}

#[derive(Clone, Debug)]
pub struct ButtonHandle {
    root: NodeId,
    label_node: NodeId,
    spinner_slot: NodeId,
    leading_icon_node: Option<(NodeId, IconName)>,
    trailing_icon_node: Option<(NodeId, IconName)>,
    size: ControlSize,
    tone: ButtonTone,
    active: bool,
    disabled: bool,
    loading: bool,
    tabular: bool,
    blocked: Rc<Cell<bool>>,
}

impl ButtonHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn label_node(&self) -> NodeId {
        self.label_node
    }

    pub const fn tone(&self) -> ButtonTone {
        self.tone
    }

    pub const fn active(&self) -> bool {
        self.active
    }

    pub const fn disabled(&self) -> bool {
        self.disabled
    }

    pub const fn loading(&self) -> bool {
        self.loading
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled = disabled;
        self.sync_visuals(window, theme);
        true
    }

    pub fn set_loading(&mut self, window: &mut Window, loading: bool, theme: &Theme) -> bool {
        if self.loading == loading || !window.is_alive(self.root) {
            return false;
        }
        self.loading = loading;
        if !loading {
            window.clear_children(self.spinner_slot);
        }
        let _ = window.set_layout_style(
            self.spinner_slot,
            if loading {
                ls().row().align_center().flex_shrink(0.0)
            } else {
                ls().display_none()
            },
        );
        if let Some((ic_node, _)) = self.leading_icon_node {
            let icon_sz = self.size.icon_size().px();
            let _ = window.set_layout_style(
                ic_node,
                if loading {
                    ls().size(icon_sz, icon_sz).flex_shrink(0.0).display_none()
                } else {
                    ls().size(icon_sz, icon_sz).flex_shrink(0.0)
                },
            );
        }
        self.sync_visuals(window, theme);
        true
    }

    pub fn set_label(&mut self, window: &mut Window, label: impl Into<SmolStr>) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        let next = label.into();
        window.set_a11y_label(self.root, next.clone());
        window.set_text(self.label_node, next)
    }

    pub fn set_tone(&mut self, window: &mut Window, tone: ButtonTone, theme: &Theme) -> bool {
        if self.tone == tone || !window.is_alive(self.root) {
            return false;
        }
        self.tone = tone;
        self.sync_visuals(window, theme);
        true
    }

    pub fn set_active(&mut self, window: &mut Window, active: bool, theme: &Theme) -> bool {
        if self.active == active || !window.is_alive(self.root) {
            return false;
        }
        self.active = active;
        self.sync_visuals(window, theme);
        true
    }

    fn sync_visuals(&self, window: &mut Window, theme: &Theme) {
        let is_blocked = self.disabled || self.loading;
        self.blocked.set(is_blocked);
        let (vis, fg) = resolve_visual(theme, self.tone, self.active);
        let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
        apply_button_interactivity(
            window,
            theme,
            self.root,
            rest_bg,
            rest_b,
            vis,
            is_blocked,
            Cursor::Pointer,
        );
        if let Some(mut c) = window.text_content(self.label_node).cloned() {
            c.style_override = Some(button_text_style(
                theme,
                self.size,
                self.tone,
                fg,
                self.tabular,
            ));
            c.version = c.version.wrapping_add(1);
            window.set_text_content_paint_only(self.label_node, c);
        }
        let icon_sz = self.size.icon_size().px();
        for (node, icon) in [self.leading_icon_node, self.trailing_icon_node]
            .into_iter()
            .flatten()
        {
            Icon::new(icon)
                .size(icon_sz)
                .color(fg)
                .update_node(window, node, fg);
        }
        sync_spinner_slot(window, theme, self.spinner_slot, self.loading, icon_sz, fg);
    }
}

widget_struct! {
    #[derive(Default)]
    pub struct Button {
        tone: ButtonTone = ButtonTone::Default,
        size: ControlSize = ControlSize::Sm,
        leading_icon: Option<IconName> = None,
        trailing_icon: Option<IconName> = None,
        active: bool = false,
        disabled: bool = false,
        loading: bool = false,
        full_width: bool = false,
        tabular: bool = false,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        const tone: ButtonTone;
        const size: ControlSize;
        const_some leading_icon: IconName;
        const_some trailing_icon: IconName;
        const active: bool;
        const disabled: bool;
        const loading: bool;
        const full_width: bool;
        const tabular: bool;
    }
}

impl Button {
    mount_opt!(box ButtonHandle, FnMut());

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> ButtonHandle {
        let mut layout = row_c(ctx.theme.spacing.xs.0)
            .height(self.size.height())
            .padding(LogicalEdges::xy(self.size.pad_x(), px(0.0)))
            .justify_center();
        if self.full_width {
            layout = layout.width_percent(1.0);
        }
        let blocked = Rc::new(Cell::new(self.disabled || self.loading));
        let (node, fg) = mount_shell(
            ctx,
            parent,
            layout,
            self.label.clone(),
            self.tone,
            self.active,
            &blocked,
            on_click,
        );
        let icon_sz = self.size.icon_size().px();
        let spinner_slot = ctx.mount_box_plain(
            node,
            if self.loading {
                ls().row().align_center().flex_shrink(0.0)
            } else {
                ls().display_none()
            },
        );
        ctx.set_pointer_transparent(spinner_slot);
        if self.loading {
            let sp_node = Spinner::new(icon_sz).color(fg).mount(ctx, spinner_slot);
            ctx.set_pointer_transparent(sp_node);
        }
        let leading_icon_node = self.leading_icon.map(|ic| {
            let ic_node = ctx.icon(node, ic, icon_sz.0, fg);
            ctx.set_pointer_transparent(ic_node);
            if self.loading {
                ctx.set_layout_style(
                    ic_node,
                    ls().size(icon_sz, icon_sz).flex_shrink(0.0).display_none(),
                );
            }
            (ic_node, ic)
        });
        let lbl = ctx.text_plain(
            node,
            self.label.clone(),
            button_text_style(&ctx.theme, self.size, self.tone, fg, self.tabular),
        );
        ctx.set_pointer_transparent(lbl);
        let trailing_icon_node = self.trailing_icon.map(|ic| {
            let ic_node = ctx.icon(node, ic, icon_sz.0, fg);
            ctx.set_pointer_transparent(ic_node);
            (ic_node, ic)
        });
        ButtonHandle {
            root: node,
            label_node: lbl,
            spinner_slot,
            leading_icon_node,
            trailing_icon_node,
            size: self.size,
            tone: self.tone,
            active: self.active,
            disabled: self.disabled,
            loading: self.loading,
            tabular: self.tabular,
            blocked,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IconButtonNodes {
    pub button: NodeId,
    pub icon: NodeId,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum IconButtonStyle {
    #[default]
    Surface,
    TintOnly,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IconTintColors {
    pub rest: Color,
    pub hover: Color,
    pub pressed: Color,
}

impl IconTintColors {
    pub fn neutral(theme: &Theme) -> Self {
        let p = theme.palette;
        Self {
            rest: p.text_secondary,
            hover: p.text_primary,
            pressed: p.text_primary.with_opacity(0.72),
        }
    }

    pub fn muted(theme: &Theme) -> Self {
        let p = theme.palette;
        Self {
            rest: p.text_muted,
            hover: p.text_primary,
            pressed: p.text_primary.with_opacity(0.72),
        }
    }

    pub fn accent(theme: &Theme) -> Self {
        let p = theme.palette;
        Self {
            rest: p.accent,
            hover: p.accent,
            pressed: p.accent.with_opacity(0.75),
        }
    }

    pub fn danger(theme: &Theme) -> Self {
        let p = theme.palette;
        Self {
            rest: p.text_secondary,
            hover: p.danger,
            pressed: p.danger.with_opacity(0.75),
        }
    }
}

pub fn icon_tint_state_style(
    theme: &Theme,
    source: NodeId,
    colors: IconTintColors,
) -> NodeStateStyle {
    let m = theme.motion;
    NodeStateStyle::default()
        .with_state_source(source)
        .with_rest(StateStyleTarget {
            fill: Some(colors.rest),
            ..Default::default()
        })
        .with_hover(StateStyleTarget {
            fill: Some(colors.hover),
            ..Default::default()
        })
        .with_pressed(StateStyleTarget {
            fill: Some(colors.pressed),
            ..Default::default()
        })
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

#[derive(Clone, Debug)]
pub struct IconButtonHandle {
    button: NodeId,
    icon_node: NodeId,
    spinner_slot: NodeId,
    icon: IconName,
    tone: ButtonTone,
    style: IconButtonStyle,
    size: ControlSize,
    active: bool,
    disabled: bool,
    loading: bool,
    icon_size: Option<LogicalPx>,
    icon_color: Option<Color>,
    tint_colors: Option<IconTintColors>,
    cursor: Cursor,
    blocked: Rc<Cell<bool>>,
}

impl IconButtonHandle {
    pub const fn root(&self) -> NodeId {
        self.button
    }

    pub const fn button(&self) -> NodeId {
        self.button
    }

    pub const fn icon_node(&self) -> NodeId {
        self.icon_node
    }

    pub const fn nodes(&self) -> IconButtonNodes {
        IconButtonNodes {
            button: self.button,
            icon: self.icon_node,
        }
    }

    pub const fn disabled(&self) -> bool {
        self.disabled
    }

    pub const fn loading(&self) -> bool {
        self.loading
    }

    pub const fn active(&self) -> bool {
        self.active
    }

    pub const fn icon(&self) -> IconName {
        self.icon
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled == disabled || !window.is_alive(self.button) {
            return false;
        }
        self.disabled = disabled;
        self.sync_visuals(window, theme);
        true
    }

    pub fn set_loading(&mut self, window: &mut Window, loading: bool, theme: &Theme) -> bool {
        if self.loading == loading || !window.is_alive(self.button) {
            return false;
        }
        self.loading = loading;
        let icon_sz = self.resolved_icon_px();
        if !loading {
            window.clear_children(self.spinner_slot);
        }
        let _ = window.set_layout_style(
            self.spinner_slot,
            if loading {
                ls().row().align_center().flex_shrink(0.0)
            } else {
                ls().display_none()
            },
        );
        let _ = window.set_layout_style(
            self.icon_node,
            if loading {
                ls().size(icon_sz, icon_sz).flex_shrink(0.0).display_none()
            } else {
                ls().size(icon_sz, icon_sz).flex_shrink(0.0)
            },
        );
        self.sync_visuals(window, theme);
        true
    }

    pub fn set_icon(&mut self, window: &mut Window, icon: IconName, theme: &Theme) -> bool {
        if self.icon == icon || !window.is_alive(self.button) {
            return false;
        }
        self.icon = icon;
        self.sync_visuals(window, theme);
        true
    }

    pub fn set_active(&mut self, window: &mut Window, active: bool, theme: &Theme) -> bool {
        if self.active == active || !window.is_alive(self.button) {
            return false;
        }
        self.active = active;
        self.sync_visuals(window, theme);
        true
    }

    pub fn set_tone(&mut self, window: &mut Window, tone: ButtonTone, theme: &Theme) -> bool {
        if self.tone == tone || !window.is_alive(self.button) {
            return false;
        }
        self.tone = tone;
        self.sync_visuals(window, theme);
        true
    }

    fn resolved_icon_px(&self) -> LogicalPx {
        self.icon_size.unwrap_or_else(|| self.size.icon_size().px())
    }

    fn resolved_tint_colors(&self, theme: &Theme) -> IconTintColors {
        if let Some(c) = self.tint_colors {
            return c;
        }
        if let Some(c) = self.icon_color {
            return IconTintColors {
                rest: c,
                hover: c,
                pressed: c.with_opacity(0.75),
            };
        }
        if self.active {
            return IconTintColors::accent(theme);
        }
        match self.tone {
            ButtonTone::Danger => IconTintColors::danger(theme),
            _ => IconTintColors::neutral(theme),
        }
    }

    fn sync_visuals(&self, window: &mut Window, theme: &Theme) {
        let is_blocked = self.disabled || self.loading;
        self.blocked.set(is_blocked);
        let icon_sz = self.resolved_icon_px();
        let spinner_color = match self.style {
            IconButtonStyle::Surface => {
                let (vis, fg) = resolve_visual(theme, self.tone, self.active);
                let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
                apply_button_interactivity(
                    window,
                    theme,
                    self.button,
                    rest_bg,
                    rest_b,
                    vis,
                    is_blocked,
                    self.cursor,
                );
                let color = self.icon_color.unwrap_or(fg);
                Icon::new(self.icon).size(icon_sz).color(color).update_node(
                    window,
                    self.icon_node,
                    color,
                );
                color
            }
            IconButtonStyle::TintOnly => {
                let mut vis = VisualStyle::default().with_radius(theme.radius.base);
                if is_blocked {
                    vis = vis.with_opacity(0.50);
                }
                let _ = window.set_visual_style(self.button, vis);
                window.set_focus_policy(
                    self.button,
                    if is_blocked {
                        FocusPolicy::None
                    } else {
                        FocusPolicy::TabStop
                    },
                );
                let _ = window.merge_inherited_patch(
                    self.button,
                    InheritedPatch {
                        cursor: InheritValue::Value(if is_blocked {
                            Cursor::NotAllowed
                        } else {
                            self.cursor
                        }),
                        enabled: InheritValue::Value(!is_blocked),
                        pointer_events: InheritValue::Value(!is_blocked),
                        ..Default::default()
                    },
                );
                let m = theme.motion;
                window.set_state_style(
                    self.button,
                    if is_blocked {
                        NodeStateStyle::default()
                    } else {
                        NodeStateStyle::default()
                            .with_focus_ring(theme.focus_ring())
                            .with_durations(m.hover_duration_s, m.press_duration_s)
                    },
                );
                let colors = self.resolved_tint_colors(theme);
                Icon::new(self.icon)
                    .size(icon_sz)
                    .color(colors.rest)
                    .update_node(window, self.icon_node, colors.rest);
                window.set_state_style(
                    self.icon_node,
                    if is_blocked {
                        NodeStateStyle::default()
                    } else {
                        icon_tint_state_style(theme, self.button, colors)
                    },
                );
                colors.rest
            }
        };
        sync_spinner_slot(
            window,
            theme,
            self.spinner_slot,
            self.loading,
            icon_sz,
            spinner_color,
        );
    }
}

widget_struct! {
    pub struct IconButton {
        tone: ButtonTone = ButtonTone::Ghost,
        style: IconButtonStyle = IconButtonStyle::Surface,
        size: ControlSize = ControlSize::Sm,
        active: bool = false,
        disabled: bool = false,
        loading: bool = false,
        icon_size: Option<LogicalPx> = None,
        icon_color: Option<Color> = None,
        tint_colors: Option<IconTintColors> = None,
        cursor: Cursor = Cursor::Pointer,
        tooltip: Option<SmolStr> = None,
    }
    new(icon: IconName => icon: IconName = icon, a11y_label: impl Into<SmolStr> => label: SmolStr = a11y_label.into())
    setters {
        const tone: ButtonTone;
        const style: IconButtonStyle;
        const size: ControlSize;
        const active: bool;
        const disabled: bool;
        const loading: bool;
        const_some icon_size: LogicalPx;
        const_some icon_color: Color;
        const_some tint_colors: IconTintColors;
        const cursor: Cursor;
        into_some tooltip: SmolStr;
    }
}

impl IconButton {
    mount_opt!(box IconButtonHandle, FnMut());

    pub fn button_layout(dim: LogicalPx) -> LayoutStyle {
        row_c(0.0).size(dim, dim).justify_center().flex_shrink(0.0)
    }

    fn resolved_icon_px(&self) -> LogicalPx {
        self.icon_size.unwrap_or_else(|| self.size.icon_size().px())
    }

    fn resolved_tint_colors(&self, theme: &Theme) -> IconTintColors {
        if let Some(c) = self.tint_colors {
            return c;
        }
        if let Some(c) = self.icon_color {
            return IconTintColors {
                rest: c,
                hover: c,
                pressed: c.with_opacity(0.75),
            };
        }
        if self.active {
            return IconTintColors::accent(theme);
        }
        match self.tone {
            ButtonTone::Danger => IconTintColors::danger(theme),
            _ => IconTintColors::neutral(theme),
        }
    }

    pub fn mount_with_nodes(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: impl FnMut() + 'static,
    ) -> IconButtonNodes {
        self.mount_boxed(ctx, parent, Some(Box::new(on_click)))
            .nodes()
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> IconButtonHandle {
        let dim = self.size.height();
        let icon_sz = self.resolved_icon_px();
        let layout = Self::button_layout(dim);
        let is_blocked = self.disabled || self.loading;
        let blocked = Rc::new(Cell::new(is_blocked));
        let (button, fg_for_spinner, icon_node) = match self.style {
            IconButtonStyle::Surface => {
                let (button, fg) = mount_shell(
                    ctx,
                    parent,
                    layout,
                    self.label.clone(),
                    self.tone,
                    self.active,
                    &blocked,
                    on_click,
                );
                if self.cursor != Cursor::Pointer && !is_blocked {
                    ctx.set_cursor(button, self.cursor);
                }
                let color = self.icon_color.unwrap_or(fg);
                let icon = ctx.icon(button, self.icon, icon_sz.0, color);
                ctx.set_pointer_transparent(icon);
                (button, color, icon)
            }
            IconButtonStyle::TintOnly => {
                let mut vis = VisualStyle::default().with_radius(ctx.theme.radius.base);
                if is_blocked {
                    vis = vis.with_opacity(0.50);
                }
                let button = ctx.mount_box(parent, layout, vis);
                ctx.configure_interactive(
                    button,
                    accesskit::Role::Button,
                    self.label.clone(),
                    None,
                    is_blocked,
                    self.cursor,
                );
                let m = ctx.theme.motion;
                if !is_blocked {
                    ctx.window.set_state_style(
                        button,
                        NodeStateStyle::default()
                            .with_focus_ring(ctx.theme.focus_ring())
                            .with_durations(m.hover_duration_s, m.press_duration_s),
                    );
                }
                if let Some(cb) = on_click {
                    wire_gated_click(ctx, button, Rc::clone(&blocked), cb);
                }
                let colors = self.resolved_tint_colors(&ctx.theme);
                let icon = ctx.icon(button, self.icon, icon_sz.0, colors.rest);
                ctx.set_pointer_transparent(icon);
                if !is_blocked {
                    ctx.window
                        .set_state_style(icon, icon_tint_state_style(&ctx.theme, button, colors));
                }
                (button, colors.rest, icon)
            }
        };
        if self.loading {
            ctx.set_layout_style(
                icon_node,
                ls().size(icon_sz, icon_sz).flex_shrink(0.0).display_none(),
            );
        }
        let spinner_slot = ctx.mount_box_plain(
            button,
            if self.loading {
                ls().row().align_center().flex_shrink(0.0)
            } else {
                ls().display_none()
            },
        );
        ctx.set_pointer_transparent(spinner_slot);
        if self.loading {
            let sp = Spinner::new(icon_sz)
                .color(fg_for_spinner)
                .mount(ctx, spinner_slot);
            ctx.set_pointer_transparent(sp);
        }
        if let Some(tip) = &self.tooltip {
            ctx.window.set_tooltip(button, Some(tip.clone()));
        }
        IconButtonHandle {
            button,
            icon_node,
            spinner_slot,
            icon: self.icon,
            tone: self.tone,
            style: self.style,
            size: self.size,
            active: self.active,
            disabled: self.disabled,
            loading: self.loading,
            icon_size: self.icon_size,
            icon_color: self.icon_color,
            tint_colors: self.tint_colors,
            cursor: self.cursor,
            blocked,
        }
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct SegmentedOption {
        icon: Option<IconName> = None,
        tooltip: Option<SmolStr> = None,
    }
    new(id: impl Into<SmolStr> => id: SmolStr = id.into(), label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        into_some tooltip: SmolStr;
    }
}

impl SegmentedOption {
    pub fn icon(id: impl Into<SmolStr>, icon: IconName, a11y_label: impl Into<SmolStr>) -> Self {
        let mut opt = Self::new(id, a11y_label);
        opt.icon = Some(icon);
        opt
    }
}

#[derive(Clone, Copy, Debug)]
enum SegmentSlot {
    Label(NodeId),
    Icon {
        node: NodeId,
        icon: IconName,
        size: LogicalPx,
    },
    Custom,
}

const fn segment_toggled(selected: bool) -> accesskit::Toggled {
    if selected {
        accesskit::Toggled::True
    } else {
        accesskit::Toggled::False
    }
}

const CAPSULE_ANIM_DURATION_S: f64 = 0.16;

fn segment_button_visual(theme: &Theme, selected: bool) -> (VisualStyle, Color) {
    let fg = if selected {
        theme.palette.text_primary
    } else {
        theme.palette.text_muted
    };
    (bg_vis(Color::TRANSPARENT, theme.radius.base), fg)
}

fn segment_capsule_visual(theme: &Theme, disabled: bool) -> VisualStyle {
    let vis = bg_vis(theme.palette.control, theme.radius.base);
    if disabled {
        vis.with_opacity(0.50)
    } else {
        vis
    }
}

fn segment_square_layout(inner_h: LogicalPx) -> LayoutStyle {
    row_c(0.0)
        .width(inner_h)
        .height_percent(1.0)
        .justify_center()
        .flex_shrink(0.0)
}

fn sync_capsule_to_button(window: &mut Window, capsule: NodeId, target_btn: NodeId, animate: bool) {
    let Some(tg) = window.node_geometry(target_btn) else {
        return;
    };
    let rect = window.node_screen_rect(target_btn);
    let (tx, ty, tw, th) = (
        rect.origin.x.0,
        rect.origin.y.0,
        tg.world_rect.size.width.0,
        tg.world_rect.size.height.0,
    );
    if tw <= 0.0 || th <= 0.0 {
        return;
    }
    let snap = window.node_motion(capsule);
    if animate
        && !window.reduce_motion()
        && let Some([cx, cy, cw, ch]) = snap.rect_override()
    {
        let curve = TransitionCurve::Timed {
            duration_s: CAPSULE_ANIM_DURATION_S,
            easing: Easing::EaseOut,
            repeat: RepeatMode::Once,
        };
        for (prop, from, to) in [
            (PropertyKind::RectX, cx, tx),
            (PropertyKind::RectY, cy, ty),
            (PropertyKind::RectW, cw, tw),
            (PropertyKind::RectH, ch, th),
        ] {
            if (from - to).abs() > 0.05 {
                window.animate_scalar(Some(capsule), prop, from, to, curve, 0.0);
            } else {
                window.set_motion_scalar(capsule, prop, to);
            }
        }
    } else {
        window.cancel_node_animations(capsule);
        window.set_motion_scalar(capsule, PropertyKind::RectX, tx);
        window.set_motion_scalar(capsule, PropertyKind::RectY, ty);
        window.set_motion_scalar(capsule, PropertyKind::RectW, tw);
        window.set_motion_scalar(capsule, PropertyKind::RectH, th);
    }
}

fn segment_text_style(
    theme: &Theme,
    size: ControlSize,
    fg: Color,
    tabular: bool,
) -> crate::text::shaper::TextStyle {
    let ts = theme.text_style(size.text_role(), fg);
    if tabular { ts.tabular() } else { ts }
}

fn mount_segment_shell(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    opt: &SegmentedOption,
    selected: bool,
    disabled: &Rc<Cell<bool>>,
    on_click: Option<Box<dyn FnMut()>>,
) -> (NodeId, Color) {
    let is_dis = disabled.get();
    let (mut vis, fg) = segment_button_visual(&ctx.theme, selected);
    let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
    if is_dis {
        vis = vis.with_opacity(0.50);
    }
    let node = ctx.mount_box(parent, layout, vis);
    ctx.configure_interactive(
        node,
        accesskit::Role::RadioButton,
        opt.label.clone(),
        None,
        is_dis,
        Cursor::Pointer,
    );
    ctx.set_a11y_toggled(node, Some(segment_toggled(selected)));
    if let Some(tip) = &opt.tooltip {
        ctx.window.set_tooltip(node, Some(tip.clone()));
    }
    attach_button_motion(ctx, node, rest_bg, rest_b, is_dis);
    if let Some(cb) = on_click {
        wire_gated_click(ctx, node, Rc::clone(disabled), cb);
    }
    (node, fg)
}

fn apply_segment_button(
    window: &mut Window,
    theme: &Theme,
    btn: NodeId,
    slot: SegmentSlot,
    size: ControlSize,
    selected: bool,
    disabled: bool,
    tabular: bool,
) {
    if !window.is_alive(btn) {
        return;
    }
    let (vis, fg) = segment_button_visual(theme, selected);
    window.set_a11y_toggled(btn, Some(segment_toggled(selected)));
    apply_button_interactivity(
        window,
        theme,
        btn,
        Color::TRANSPARENT,
        None,
        vis,
        disabled,
        Cursor::Pointer,
    );
    match slot {
        SegmentSlot::Label(label) => {
            if let Some(mut c) = window.text_content(label).cloned() {
                c.style_override = Some(segment_text_style(theme, size, fg, tabular));
                c.version = c.version.wrapping_add(1);
                window.set_text_content_paint_only(label, c);
            }
        }
        SegmentSlot::Icon {
            node,
            icon,
            size: icon_sz,
        } => {
            if window.is_alive(node) {
                Icon::new(icon)
                    .size(icon_sz)
                    .color(fg)
                    .update_node(window, node, fg);
            }
        }
        SegmentSlot::Custom => {}
    }
}

#[derive(Clone, Debug)]
pub struct SegmentedControlHandle {
    root: NodeId,
    capsule: NodeId,
    buttons: Vec<NodeId>,
    slots: Vec<SegmentSlot>,
    size: ControlSize,
    tabular: bool,
    selected: Rc<Cell<usize>>,
    disabled: Rc<Cell<bool>>,
}

impl SegmentedControlHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }
    pub fn buttons(&self) -> &[NodeId] {
        &self.buttons
    }
    pub fn selected(&self) -> usize {
        self.selected.get()
    }
    pub fn disabled(&self) -> bool {
        self.disabled.get()
    }

    pub fn set_selected(&mut self, window: &mut Window, selected: usize, theme: &Theme) -> bool {
        if self.buttons.is_empty() || !window.is_alive(self.root) {
            return false;
        }
        let next = selected.min(self.buttons.len() - 1);
        let prev = self.selected.get();
        if prev == next {
            return false;
        }
        self.selected.set(next);
        let dis = self.disabled.get();
        apply_segment_button(
            window,
            theme,
            self.buttons[prev],
            self.slots[prev],
            self.size,
            false,
            dis,
            self.tabular,
        );
        apply_segment_button(
            window,
            theme,
            self.buttons[next],
            self.slots[next],
            self.size,
            true,
            dis,
            self.tabular,
        );
        sync_capsule_to_button(
            window,
            self.capsule,
            self.buttons[next],
            !theme.config.reduce_motion,
        );
        true
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled.get() == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled.set(disabled);
        let _ = window.set_visual_style(self.capsule, segment_capsule_visual(theme, disabled));
        let cur = self.selected.get();
        for (idx, (&btn, &slot)) in self.buttons.iter().zip(&self.slots).enumerate() {
            apply_segment_button(
                window,
                theme,
                btn,
                slot,
                self.size,
                idx == cur,
                disabled,
                self.tabular,
            );
        }
        true
    }
}

widget_struct! {
    pub struct SegmentedControl {
        size: ControlSize = ControlSize::Xs,
        disabled: bool = false,
        tabular: bool = false,
        a11y_label: Option<SmolStr> = None,
    }
    new(options: Vec<SegmentedOption> => options: Vec<SegmentedOption> = options, selected: usize => selected: usize = selected)
    setters {
        const size: ControlSize;
        const disabled: bool;
        const tabular: bool;
        into_some a11y_label: SmolStr;
    }
}

impl SegmentedControl {
    mount_opt!(rc SegmentedControlHandle, FnMut(usize));

    pub fn mount_custom<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mut mount_content: impl FnMut(&mut UiContext<'_>, NodeId, usize, bool) -> T,
    ) -> (SegmentedControlHandle, Vec<T>) {
        self.mount_custom_boxed(ctx, parent, &mut mount_content, None)
    }

    pub fn mount_custom_with<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mut mount_content: impl FnMut(&mut UiContext<'_>, NodeId, usize, bool) -> T,
        on_select: impl FnMut(usize) + 'static,
    ) -> (SegmentedControlHandle, Vec<T>) {
        self.mount_custom_boxed(
            ctx,
            parent,
            &mut mount_content,
            Some(Rc::new(RefCell::new(on_select))),
        )
    }

    fn mount_track(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
    ) -> (NodeId, NodeId, usize, LogicalPx) {
        let sp = ctx.theme.spacing;
        let track = ctx.mount_surface(
            parent,
            SurfaceRole::SectionCard,
            row_c(sp.xxs.0)
                .height(self.size.height())
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(sp.xxs))
                .relative()
                .overflow_hidden(),
        );
        ctx.set_a11y(
            track,
            accesskit::Role::RadioGroup,
            self.a11y_label
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("segmented control")),
            None,
        );
        let inner_h = px((self.size.height().0 - sp.xxs.0 * 2.0).max(1.0));
        let cap_lay = if self.options.is_empty() {
            ls().absolute().display_none()
        } else {
            ls().absolute()
                .inset_xy(sp.xxs, sp.xxs)
                .size(px(0.0), inner_h)
        };
        let capsule = ctx.mount_box(
            track,
            cap_lay,
            segment_capsule_visual(&ctx.theme, self.disabled),
        );
        ctx.set_pointer_transparent(capsule);
        ctx.set_a11y_hidden(capsule, true);
        let sel_idx = if self.options.is_empty() {
            0
        } else {
            self.selected.min(self.options.len() - 1)
        };
        (track, capsule, sel_idx, inner_h)
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_handle(
        &self,
        ctx: &mut UiContext<'_>,
        track: NodeId,
        capsule: NodeId,
        buttons: Vec<NodeId>,
        slots: Vec<SegmentSlot>,
        sel_idx: usize,
        disabled: Rc<Cell<bool>>,
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> SegmentedControlHandle {
        let selected = Rc::new(Cell::new(sel_idx));
        for (idx, &btn) in buttons.iter().enumerate() {
            let sel_obs = Rc::clone(&selected);
            ctx.window.on_layout_change(btn, move |_, win| {
                if sel_obs.get() == idx {
                    sync_capsule_to_button(win, capsule, btn, false);
                }
            });
        }
        if !buttons.is_empty() {
            let scroll_ancs: Vec<NodeId> =
                std::iter::successors(ctx.window.parent(track), |&n| ctx.window.parent(n))
                    .filter(|&n| ctx.window.scroll().get(n).is_some())
                    .collect();
            for anc in scroll_ancs {
                let sel_sc = Rc::clone(&selected);
                let btns = buttons.clone();
                ctx.window.on_scroll_change(anc, move |_, win| {
                    let btn = btns[sel_sc.get()];
                    sync_capsule_to_button(win, capsule, btn, false);
                });
            }
        }
        if let Some(cb) = shared {
            let dis = Rc::clone(&disabled);
            let gated: Rc<RefCell<dyn FnMut(usize)>> = Rc::new(RefCell::new(move |idx| {
                if !dis.get() {
                    (cb.borrow_mut())(idx);
                }
            }));
            wire_roving_keys(ctx, track, self.options.len(), Rc::clone(&selected), gated);
        }
        SegmentedControlHandle {
            root: track,
            capsule,
            buttons,
            slots,
            size: self.size,
            tabular: self.tabular,
            selected,
            disabled,
        }
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> SegmentedControlHandle {
        let (track, capsule, sel_idx, inner_h) = self.mount_track(ctx, parent);
        let icon_sz = self.size.icon_size().px();
        let disabled = Rc::new(Cell::new(self.disabled));
        let mut buttons = Vec::with_capacity(self.options.len());
        let mut slots = Vec::with_capacity(self.options.len());
        for (idx, opt) in self.options.iter().enumerate() {
            let is_sel = idx == sel_idx;
            let cb = shared.as_ref().map(|cb| {
                let cb = Rc::clone(cb);
                Box::new(move || (cb.borrow_mut())(idx)) as Box<dyn FnMut()>
            });
            if let Some(icon) = opt.icon {
                let layout = segment_square_layout(inner_h);
                let (btn, fg) = mount_segment_shell(ctx, track, layout, opt, is_sel, &disabled, cb);
                let icon_node = ctx.icon(btn, icon, icon_sz.0, fg);
                ctx.set_pointer_transparent(icon_node);
                ctx.set_a11y_hidden(icon_node, true);
                buttons.push(btn);
                slots.push(SegmentSlot::Icon {
                    node: icon_node,
                    icon,
                    size: icon_sz,
                });
            } else {
                let layout = row_c(ctx.theme.spacing.xs.0)
                    .height_percent(1.0)
                    .padding(LogicalEdges::xy(self.size.pad_x(), px(0.0)))
                    .justify_center();
                let (btn, fg) = mount_segment_shell(ctx, track, layout, opt, is_sel, &disabled, cb);
                let lbl = ctx.text_plain(
                    btn,
                    opt.label.clone(),
                    segment_text_style(&ctx.theme, self.size, fg, self.tabular),
                );
                ctx.set_pointer_transparent(lbl);
                buttons.push(btn);
                slots.push(SegmentSlot::Label(lbl));
            }
        }
        self.finalize_handle(
            ctx, track, capsule, buttons, slots, sel_idx, disabled, shared,
        )
    }

    fn mount_custom_boxed<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mount_content: &mut dyn FnMut(&mut UiContext<'_>, NodeId, usize, bool) -> T,
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> (SegmentedControlHandle, Vec<T>) {
        let mut items = Vec::with_capacity(self.options.len());
        let handle = self.mount_custom_shell(
            ctx,
            parent,
            &mut |c, btn, idx, is_sel| items.push(mount_content(c, btn, idx, is_sel)),
            shared,
        );
        (handle, items)
    }

    fn mount_custom_shell(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mount_content: &mut dyn FnMut(&mut UiContext<'_>, NodeId, usize, bool),
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> SegmentedControlHandle {
        let (track, capsule, sel_idx, inner_h) = self.mount_track(ctx, parent);
        let disabled = Rc::new(Cell::new(self.disabled));
        let mut buttons = Vec::with_capacity(self.options.len());
        let mut slots = Vec::with_capacity(self.options.len());
        for (idx, opt) in self.options.iter().enumerate() {
            let is_sel = idx == sel_idx;
            let cb = shared.as_ref().map(|cb| {
                let cb = Rc::clone(cb);
                Box::new(move || (cb.borrow_mut())(idx)) as Box<dyn FnMut()>
            });
            let layout = segment_square_layout(inner_h);
            let (btn, _) = mount_segment_shell(ctx, track, layout, opt, is_sel, &disabled, cb);
            mount_content(ctx, btn, idx, is_sel);
            buttons.push(btn);
            slots.push(SegmentSlot::Custom);
        }
        self.finalize_handle(
            ctx, track, capsule, buttons, slots, sel_idx, disabled, shared,
        )
    }
}
