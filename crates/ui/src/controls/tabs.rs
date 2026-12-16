use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;

use crate::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    color::Color,
    kit::{
        context::{UiContext, bg_vis, ls, row_c},
        interactive::{
            attach_button_motion, build_button_state_style, is_activate, wire_roving_keys,
        },
    },
    math::{LogicalEdges, px},
    style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, VisualStyle},
    theme::{ControlSize, Theme},
    tree::{FocusPolicy, NodeId},
};

pub fn underline_tab_container_layout(
    theme: &Theme,
    size: ControlSize,
    flush_bottom: bool,
) -> LayoutStyle {
    let base = row_c(theme.spacing.xs.0).width_percent(1.0);
    if flush_bottom {
        base.height_percent(1.0)
    } else {
        base.height(size.height())
    }
}

pub fn underline_tab_item_layout(size: ControlSize, flush_bottom: bool) -> LayoutStyle {
    let base = ls().column().justify_between().align_center();
    if flush_bottom {
        base.height_percent(1.0)
    } else {
        base.height(size.height())
    }
}

pub fn underline_tab_visual(theme: &Theme, active: bool, accented: bool) -> (VisualStyle, Color) {
    let (p, r) = (theme.palette, theme.radius.base);
    let bg = if active {
        p.control_subtle
    } else {
        Color::TRANSPARENT
    };
    let fg = match (active, accented) {
        (true, true) => p.accent,
        (true, false) => p.text_primary,
        (false, true) => p.accent.with_opacity(0.75),
        (false, false) => p.text_muted,
    };
    (bg_vis(bg, r), fg)
}

pub fn underline_tab_state_style(theme: &Theme, active: bool) -> NodeStateStyle {
    let rest_bg = if active {
        theme.palette.control_subtle
    } else {
        Color::TRANSPARENT
    };
    build_button_state_style(theme, rest_bg, None)
}

pub fn underline_tab_indicator_layout() -> LayoutStyle {
    ls().width_percent(1.0).height(px(2.0)).flex_shrink(0.0)
}

pub fn underline_tab_indicator_visual(theme: &Theme, active: bool) -> VisualStyle {
    bg_vis(
        if active {
            theme.palette.accent
        } else {
            Color::TRANSPARENT
        },
        theme.radius.none,
    )
}

pub fn animate_underline_tab_indicator(
    window: &mut Window,
    theme: &Theme,
    indicator: NodeId,
    active: bool,
    animate: bool,
) {
    if active && animate {
        window.animate_scalar(
            Some(indicator),
            PropertyKind::ScaleX,
            0.4,
            1.0,
            TransitionCurve::Timed {
                duration_s: theme.motion.hover_duration_s,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    } else {
        window.cancel_node_animations(indicator);
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_tab_item(
    window: &mut Window,
    theme: &Theme,
    size: ControlSize,
    tab: NodeId,
    label: NodeId,
    ind: NodeId,
    active: bool,
    disabled: bool,
    animate_ind: bool,
) {
    if !window.is_alive(tab) {
        return;
    }
    let (mut vis, fg) = underline_tab_visual(theme, active, false);
    let rest_bg = vis.background;
    if disabled {
        vis = vis.with_opacity(0.45);
    }
    let _ = window.set_visual_style(tab, vis);
    window.set_a11y_selected(tab, Some(active));
    window.set_focus_policy(
        tab,
        if disabled {
            FocusPolicy::None
        } else {
            FocusPolicy::TabStop
        },
    );
    let _ = window.merge_inherited_patch(
        tab,
        InheritedPatch {
            cursor: InheritValue::Value(if disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            }),
            enabled: InheritValue::Value(!disabled),
            pointer_events: InheritValue::Value(!disabled),
            ..Default::default()
        },
    );
    if disabled {
        window.set_state_style(tab, NodeStateStyle::default());
    } else {
        window.set_state_style(tab, underline_tab_state_style(theme, active));
        let cur = window.node_motion(tab);
        window.animate_color(
            Some(tab),
            PropertyKind::Fill,
            cur.fill.unwrap_or(rest_bg),
            rest_bg,
            theme.motion.hover_duration_s,
            Easing::EaseOut,
            RepeatMode::Once,
            0.0,
        );
    }
    if let Some(mut c) = window.text_content(label).cloned() {
        c.style_override = Some(theme.text_style(size.text_role(), fg));
        c.version = c.version.wrapping_add(1);
        window.set_text_content_paint_only(label, c);
    }
    if window.is_alive(ind) {
        let _ = window.set_visual_style(ind, underline_tab_indicator_visual(theme, active));
        animate_underline_tab_indicator(window, theme, ind, active, animate_ind);
    }
}

#[derive(Clone, Debug)]
pub struct TabBarHandle {
    root: NodeId,
    size: ControlSize,
    tabs: Vec<NodeId>,
    labels: Vec<NodeId>,
    indicators: Vec<NodeId>,
    active: Rc<Cell<usize>>,
    disabled: Rc<Cell<bool>>,
}

impl TabBarHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }
    pub fn tabs(&self) -> &[NodeId] {
        &self.tabs
    }
    pub fn active(&self) -> usize {
        self.active.get()
    }
    pub fn disabled(&self) -> bool {
        self.disabled.get()
    }

    pub fn set_active(&mut self, window: &mut Window, active: usize, theme: &Theme) -> bool {
        if self.tabs.is_empty() || !window.is_alive(self.root) {
            return false;
        }
        let next = active.min(self.tabs.len() - 1);
        let prev = self.active.get();
        if prev == next {
            return false;
        }
        self.active.set(next);
        let dis = self.disabled.get();
        apply_tab_item(
            window,
            theme,
            self.size,
            self.tabs[prev],
            self.labels[prev],
            self.indicators[prev],
            false,
            dis,
            false,
        );
        apply_tab_item(
            window,
            theme,
            self.size,
            self.tabs[next],
            self.labels[next],
            self.indicators[next],
            true,
            dis,
            true,
        );
        true
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled.get() == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled.set(disabled);
        let cur = self.active.get();
        for idx in 0..self.tabs.len() {
            apply_tab_item(
                window,
                theme,
                self.size,
                self.tabs[idx],
                self.labels[idx],
                self.indicators[idx],
                idx == cur,
                disabled,
                false,
            );
        }
        true
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct TabItem {}
    new(id: impl Into<SmolStr> => id: SmolStr = id.into(), label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {}
}

widget_struct! {
    pub struct TabBar {
        size: ControlSize = ControlSize::Sm,
        flush_bottom: bool = false,
        disabled: bool = false,
    }
    new(items: Vec<TabItem> => items: Vec<TabItem> = items, active: usize => active: usize = active)
    setters {
        const size: ControlSize;
        const flush_bottom: bool;
        const disabled: bool;
    }
}

impl TabBar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> TabBarHandle {
        let sp = ctx.theme.spacing;
        let bar = ctx.mount_box_plain(
            parent,
            underline_tab_container_layout(&ctx.theme, self.size, self.flush_bottom),
        );
        ctx.set_a11y(bar, accesskit::Role::TabList, "tabs", None);
        let active_idx = if self.items.is_empty() {
            0
        } else {
            self.active.min(self.items.len() - 1)
        };
        let mut tabs = Vec::with_capacity(self.items.len());
        let mut labels = Vec::with_capacity(self.items.len());
        let mut indicators = Vec::with_capacity(self.items.len());
        let role = self.size.text_role();
        let tab_lay = underline_tab_item_layout(self.size, self.flush_bottom);
        let ind_lay = underline_tab_indicator_layout();
        for (idx, item) in self.items.iter().enumerate() {
            let active = idx == active_idx;
            let (mut vis, fg) = underline_tab_visual(&ctx.theme, active, false);
            let rest_bg = vis.background;
            if self.disabled {
                vis = vis.with_opacity(0.45);
            }
            let tab = ctx.mount_box(bar, tab_lay.clone(), vis);
            ctx.configure_interactive(
                tab,
                accesskit::Role::Tab,
                item.label.clone(),
                None,
                self.disabled,
                Cursor::Pointer,
            );
            ctx.set_a11y_selected(tab, Some(active));
            attach_button_motion(ctx, tab, rest_bg, None, self.disabled);
            let row = ctx.mount_box_plain(
                tab,
                row_c(0.0)
                    .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                    .flex_grow(1.0),
            );
            ctx.set_pointer_transparent(row);
            let lbl = ctx.text(row, item.label.clone(), role, fg);
            ctx.set_pointer_transparent(lbl);
            let ind_node = ctx.mount_box(
                tab,
                ind_lay.clone(),
                underline_tab_indicator_visual(&ctx.theme, active),
            );
            ctx.set_pointer_transparent(ind_node);
            animate_underline_tab_indicator(ctx.window, &ctx.theme, ind_node, active, active);
            tabs.push(tab);
            labels.push(lbl);
            indicators.push(ind_node);
        }
        TabBarHandle {
            root: bar,
            size: self.size,
            tabs,
            labels,
            indicators,
            active: Rc::new(Cell::new(active_idx)),
            disabled: Rc::new(Cell::new(self.disabled)),
        }
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: impl FnMut(usize) + 'static,
    ) -> TabBarHandle {
        self.mount_with_boxed(ctx, parent, Rc::new(RefCell::new(on_select)))
    }

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        shared: Rc<RefCell<dyn FnMut(usize)>>,
    ) -> TabBarHandle {
        let handle = self.mount(ctx, parent);
        for (idx, &node) in handle.tabs.iter().enumerate() {
            let cb = Rc::clone(&shared);
            let dis = Rc::clone(&handle.disabled);
            for phase in [
                crate::interaction::EventPhase::Target,
                crate::interaction::EventPhase::Bubble,
            ] {
                let cb = Rc::clone(&cb);
                let dis = Rc::clone(&dis);
                ctx.window.on_event(node, phase, move |ev, _| {
                    if is_activate(&ev.event) {
                        if !dis.get() {
                            (cb.borrow_mut())(idx);
                        }
                        crate::interaction::Propagation::Stop
                    } else {
                        crate::interaction::Propagation::Continue
                    }
                });
            }
        }
        let dis = Rc::clone(&handle.disabled);
        let gated: Rc<RefCell<dyn FnMut(usize)>> = Rc::new(RefCell::new(move |idx| {
            if !dis.get() {
                (shared.borrow_mut())(idx);
            }
        }));
        wire_roving_keys(
            ctx,
            handle.root,
            handle.tabs.len(),
            Rc::clone(&handle.active),
            gated,
        );
        handle
    }
}
