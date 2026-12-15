use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;

use crate::{
    animation::{Easing, PropertyKind, RepeatMode},
    app::Window,
    color::Color,
    kit::{
        context::{UiContext, bg_vis, border_vis, mono_ts, row_c},
        icon::{Icon, IconName},
        interactive::{
            attach_button_motion, build_button_state_style, wire_click_handler, wire_roving_keys,
        },
        surface::ContentBox,
    },
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    theme::{ControlSize, SurfaceRole, Theme},
    tree::NodeId,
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
    let (p, r) = (&theme.palette, theme.radius.control);
    let b = |bg, bc| border_vis(bg, r, bc);
    match tone {
        ButtonTone::Primary => (bg_vis(p.accent, r), p.on_accent),
        ButtonTone::Default => (theme.surface_visual(SurfaceRole::Control), p.text_primary),
        ButtonTone::Secondary => (b(p.control_subtle, p.content_border), p.text_primary),
        ButtonTone::Ghost if active => (b(p.accent_soft, p.accent_border), p.accent),
        ButtonTone::Ghost => (bg_vis(Color::TRANSPARENT, r), p.text_secondary),
        ButtonTone::Buy => (b(p.market_up_soft, p.market_up_border), p.market_up),
        ButtonTone::Sell => (b(p.market_down_soft, p.market_down_border), p.market_down),
        ButtonTone::Danger => (b(p.danger_soft, p.danger.with_opacity(0.42)), p.danger),
    }
}

fn rest_border_of(vis: &VisualStyle) -> Option<Color> {
    (vis.border.width.0 > 0.0 && !vis.border.color.is_transparent()).then_some(vis.border.color)
}

fn mount_shell(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    label: SmolStr,
    tone: ButtonTone,
    active: bool,
    disabled: bool,
    on_click: Option<Box<dyn FnMut()>>,
) -> (NodeId, Color) {
    let (mut vis, fg) = resolve_visual(&ctx.theme, tone, active);
    let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
    if disabled {
        vis = vis.with_opacity(0.50);
    }
    let node = ctx.mount_box(parent, layout, vis);
    ctx.configure_interactive(
        node,
        accesskit::Role::Button,
        label,
        None,
        disabled,
        Cursor::Pointer,
    );
    attach_button_motion(ctx, node, rest_bg, rest_b, disabled);
    if let Some(cb) = on_click {
        wire_click_handler(ctx, node, disabled, cb);
    }
    (node, fg)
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
        const full_width: bool;
        const tabular: bool;
    }
}

impl Button {
    mount_opt!(box NodeId, FnMut());

    fn mount_boxed_with_label(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> (NodeId, NodeId) {
        let d = ctx.theme.density;
        let font_sz = d.control_font_size(self.size);
        let mut layout = row_c(5.0)
            .height(d.control_height(self.size))
            .padding(LogicalEdges::xy(d.control_pad_x(self.size), px(0.0)))
            .justify_center();
        if self.full_width {
            layout = layout.width_percent(1.0);
        }
        let (node, fg) = mount_shell(
            ctx,
            parent,
            layout,
            self.label.clone(),
            self.tone,
            self.active,
            self.disabled,
            on_click,
        );
        let icon_sz = (font_sz.0 + 1.0).clamp(11.0, 15.0);
        if let Some(ic) = self.leading_icon {
            ctx.icon(node, ic, icon_sz, fg);
        }
        let w = if matches!(
            self.tone,
            ButtonTone::Primary | ButtonTone::Buy | ButtonTone::Sell
        ) {
            600
        } else {
            500
        };
        let lbl = ctx.text_plain(
            node,
            self.label.clone(),
            mono_ts(font_sz, w, fg, self.tabular),
        );
        if let Some(ic) = self.trailing_icon {
            ctx.icon(node, ic, icon_sz, fg);
        }
        (node, lbl)
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> NodeId {
        self.mount_boxed_with_label(ctx, parent, on_click).0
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

widget_struct! {
    pub struct IconButton {
        tone: ButtonTone = ButtonTone::Ghost,
        style: IconButtonStyle = IconButtonStyle::Surface,
        size: ControlSize = ControlSize::Sm,
        active: bool = false,
        disabled: bool = false,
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
        const_some icon_size: LogicalPx;
        const_some icon_color: Color;
        const_some tint_colors: IconTintColors;
        const cursor: Cursor;
        into_some tooltip: SmolStr;
    }
}

impl IconButton {
    pub fn button_layout(dim: LogicalPx) -> LayoutStyle {
        row_c(0.0).size(dim, dim).justify_center().flex_shrink(0.0)
    }

    fn resolved_icon_px(&self, dim: LogicalPx) -> LogicalPx {
        self.icon_size
            .unwrap_or_else(|| px((((dim.0 * 0.60) / 2.0).round() * 2.0).clamp(12.0, 18.0)))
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
        self.mount_with_nodes_boxed(ctx, parent, Box::new(on_click))
    }

    fn mount_with_nodes_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Box<dyn FnMut()>,
    ) -> IconButtonNodes {
        let dim = ctx.theme.density.control_height(self.size);
        let icon_sz = self.resolved_icon_px(dim);
        let layout = Self::button_layout(dim);
        let nodes = match self.style {
            IconButtonStyle::Surface => {
                let (button, fg) = mount_shell(
                    ctx,
                    parent,
                    layout,
                    self.label.clone(),
                    self.tone,
                    self.active,
                    self.disabled,
                    Some(on_click),
                );
                if self.cursor != Cursor::Pointer && !self.disabled {
                    ctx.set_cursor(button, self.cursor);
                }
                let color = self.icon_color.unwrap_or(fg);
                let icon = ctx.icon(button, self.icon, icon_sz.0, color);
                ctx.set_pointer_transparent(icon);
                IconButtonNodes { button, icon }
            }
            IconButtonStyle::TintOnly => {
                let mut vis = VisualStyle::default().with_radius(ctx.theme.radius.control);
                if self.disabled {
                    vis = vis.with_opacity(0.50);
                }
                let button = ctx.mount_box(parent, layout, vis);
                ctx.configure_interactive(
                    button,
                    accesskit::Role::Button,
                    self.label.clone(),
                    None,
                    self.disabled,
                    self.cursor,
                );
                let m = ctx.theme.motion;
                ctx.window.set_state_style(
                    button,
                    NodeStateStyle::default()
                        .with_focus_ring(ctx.theme.focus_ring())
                        .with_durations(m.hover_duration_s, m.press_duration_s),
                );
                wire_click_handler(ctx, button, self.disabled, on_click);
                let colors = self.resolved_tint_colors(&ctx.theme);
                let icon = ctx.icon(button, self.icon, icon_sz.0, colors.rest);
                ctx.set_pointer_transparent(icon);
                if !self.disabled {
                    ctx.window
                        .set_state_style(icon, icon_tint_state_style(&ctx.theme, button, colors));
                }
                IconButtonNodes { button, icon }
            }
        };
        if let Some(tip) = &self.tooltip {
            ctx.window.set_tooltip(nodes.button, Some(tip.clone()));
        }
        nodes
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: impl FnMut() + 'static,
    ) -> NodeId {
        self.mount_with_nodes(ctx, parent, on_click).button
    }

    pub fn apply_in_place(&self, window: &mut Window, theme: &Theme, nodes: IconButtonNodes) {
        if !window.is_alive(nodes.button) {
            return;
        }
        let dim = theme.density.control_height(self.size);
        if window
            .layout_style(nodes.button)
            .is_some_and(|ls| !ls.is_display_none())
        {
            let _ = window.set_layout_style(nodes.button, Self::button_layout(dim));
        }
        let icon_sz = self.resolved_icon_px(dim);
        let _ = window.set_layout_style(
            nodes.icon,
            LayoutStyle::default()
                .size(icon_sz, icon_sz)
                .flex_shrink(0.0),
        );
        window.set_a11y_label(nodes.button, self.label.clone());
        window.set_tooltip(nodes.button, self.tooltip.clone());
        match self.style {
            IconButtonStyle::Surface => {
                let (mut vis, fg) = resolve_visual(theme, self.tone, self.active);
                let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
                if self.disabled {
                    vis = vis.with_opacity(0.50);
                }
                let _ = window.set_visual_style(nodes.button, vis);
                if !self.disabled {
                    let st = build_button_state_style(theme, rest_bg, rest_b);
                    window.set_state_style(nodes.button, st);
                }
                let color = self.icon_color.unwrap_or(fg);
                Icon::new(self.icon)
                    .size(icon_sz)
                    .color(color)
                    .update_node(window, nodes.icon, color);
            }
            IconButtonStyle::TintOnly => {
                let mut vis = VisualStyle::default().with_radius(theme.radius.control);
                if self.disabled {
                    vis = vis.with_opacity(0.50);
                }
                let _ = window.set_visual_style(nodes.button, vis);
                let m = theme.motion;
                window.set_state_style(
                    nodes.button,
                    NodeStateStyle::default()
                        .with_focus_ring(theme.focus_ring())
                        .with_durations(m.hover_duration_s, m.press_duration_s),
                );
                let colors = self.resolved_tint_colors(theme);
                Icon::new(self.icon)
                    .size(icon_sz)
                    .color(colors.rest)
                    .update_node(window, nodes.icon, colors.rest);
                if !self.disabled {
                    window.set_state_style(
                        nodes.icon,
                        icon_tint_state_style(theme, nodes.button, colors),
                    );
                }
            }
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

fn segment_button_visual(theme: &Theme, selected: bool) -> (VisualStyle, Color) {
    let tone = if selected {
        ButtonTone::Default
    } else {
        ButtonTone::Ghost
    };
    resolve_visual(theme, tone, selected)
}

fn mount_segment_shell(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    opt: &SegmentedOption,
    selected: bool,
    on_click: Option<Box<dyn FnMut()>>,
) -> (NodeId, Color) {
    let (vis, fg) = segment_button_visual(&ctx.theme, selected);
    let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
    let node = ctx.mount_box(parent, layout, vis);
    ctx.configure_interactive(
        node,
        accesskit::Role::RadioButton,
        opt.label.clone(),
        None,
        false,
        Cursor::Pointer,
    );
    ctx.set_a11y_toggled(node, Some(segment_toggled(selected)));
    if let Some(tip) = &opt.tooltip {
        ctx.window.set_tooltip(node, Some(tip.clone()));
    }
    attach_button_motion(ctx, node, rest_bg, rest_b, false);
    if let Some(cb) = on_click {
        wire_click_handler(ctx, node, false, cb);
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
) {
    if !window.is_alive(btn) {
        return;
    }
    let (vis, fg) = segment_button_visual(theme, selected);
    let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
    let _ = window.set_visual_style(btn, vis);
    window.set_a11y_toggled(btn, Some(segment_toggled(selected)));
    let cur = window.node_motion(btn);
    let st = build_button_state_style(theme, rest_bg, rest_b);
    window.set_state_style(btn, st);
    window.animate_color(
        Some(btn),
        PropertyKind::Fill,
        cur.fill.unwrap_or(rest_bg),
        rest_bg,
        theme.motion.hover_duration_s,
        Easing::EaseOut,
        RepeatMode::Once,
        0.0,
    );
    match slot {
        SegmentSlot::Label(label) => {
            if let Some(mut c) = window.text_content(label).cloned() {
                let font_sz = theme.density.control_font_size(size);
                c.style_override = Some(mono_ts(font_sz, 500, fg, true));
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
    buttons: Vec<NodeId>,
    slots: Vec<SegmentSlot>,
    size: ControlSize,
    selected: Rc<Cell<usize>>,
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
        apply_segment_button(
            window,
            theme,
            self.buttons[prev],
            self.slots[prev],
            self.size,
            false,
        );
        apply_segment_button(
            window,
            theme,
            self.buttons[next],
            self.slots[next],
            self.size,
            true,
        );
        true
    }
}

widget_struct! {
    pub struct SegmentedControl {
        size: ControlSize = ControlSize::Xs,
        a11y_label: Option<SmolStr> = None,
    }
    new(options: Vec<SegmentedOption> => options: Vec<SegmentedOption> = options, selected: usize => selected: usize = selected)
    setters {
        const size: ControlSize;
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

    fn mount_track(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, usize) {
        let track = ContentBox::new()
            .layout(row_c(2.0).padding(LogicalEdges::all(px(2.0))))
            .mount(ctx, parent);
        ctx.set_a11y(
            track,
            accesskit::Role::RadioGroup,
            self.a11y_label
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("segmented control")),
            None,
        );
        let sel_idx = if self.options.is_empty() {
            0
        } else {
            self.selected.min(self.options.len() - 1)
        };
        (track, sel_idx)
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> SegmentedControlHandle {
        let (track, sel_idx) = self.mount_track(ctx, parent);
        let d = ctx.theme.density;
        let dim = d.control_height(self.size);
        let font_sz = d.control_font_size(self.size);
        let icon_sz = px((((dim.0 * 0.60) / 2.0).round() * 2.0).clamp(12.0, 18.0));
        let mut buttons = Vec::with_capacity(self.options.len());
        let mut slots = Vec::with_capacity(self.options.len());
        for (idx, opt) in self.options.iter().enumerate() {
            let is_sel = idx == sel_idx;
            let cb = shared.as_ref().map(|cb| {
                let cb = Rc::clone(cb);
                Box::new(move || (cb.borrow_mut())(idx)) as Box<dyn FnMut()>
            });
            if let Some(icon) = opt.icon {
                let layout = IconButton::button_layout(dim);
                let (btn, fg) = mount_segment_shell(ctx, track, layout, opt, is_sel, cb);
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
                let layout = row_c(5.0)
                    .height(dim)
                    .padding(LogicalEdges::xy(d.control_pad_x(self.size), px(0.0)))
                    .justify_center();
                let (btn, fg) = mount_segment_shell(ctx, track, layout, opt, is_sel, cb);
                let lbl = ctx.text_plain(btn, opt.label.clone(), mono_ts(font_sz, 500, fg, true));
                buttons.push(btn);
                slots.push(SegmentSlot::Label(lbl));
            }
        }
        let selected = Rc::new(Cell::new(sel_idx));
        if let Some(cb) = shared {
            wire_roving_keys(ctx, track, self.options.len(), Rc::clone(&selected), cb);
        }
        SegmentedControlHandle {
            root: track,
            buttons,
            slots,
            size: self.size,
            selected,
        }
    }

    fn mount_custom_boxed<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mount_content: &mut dyn FnMut(&mut UiContext<'_>, NodeId, usize, bool) -> T,
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> (SegmentedControlHandle, Vec<T>) {
        let (track, sel_idx) = self.mount_track(ctx, parent);
        let dim = ctx.theme.density.control_height(self.size);
        let mut buttons = Vec::with_capacity(self.options.len());
        let mut slots = Vec::with_capacity(self.options.len());
        let mut items = Vec::with_capacity(self.options.len());
        for (idx, opt) in self.options.iter().enumerate() {
            let is_sel = idx == sel_idx;
            let cb = shared.as_ref().map(|cb| {
                let cb = Rc::clone(cb);
                Box::new(move || (cb.borrow_mut())(idx)) as Box<dyn FnMut()>
            });
            let layout = IconButton::button_layout(dim);
            let (btn, _) = mount_segment_shell(ctx, track, layout, opt, is_sel, cb);
            let item = mount_content(ctx, btn, idx, is_sel);
            buttons.push(btn);
            slots.push(SegmentSlot::Custom);
            items.push(item);
        }
        let selected = Rc::new(Cell::new(sel_idx));
        if let Some(cb) = shared {
            wire_roving_keys(ctx, track, self.options.len(), Rc::clone(&selected), cb);
        }
        (
            SegmentedControlHandle {
                root: track,
                buttons,
                slots,
                size: self.size,
                selected,
            },
            items,
        )
    }
}
