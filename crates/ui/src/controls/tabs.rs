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
    style::{Cursor, InheritValue, InheritedPatch, NodeStateStyle, VisualStyle},
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabStyle {
    #[default]
    Underline,
    Segmented,
    CompactPanel,
}

fn tab_visual(theme: &Theme, style: TabStyle, active: bool) -> (VisualStyle, Color) {
    let (p, r) = (theme.palette, theme.radius.sm);
    match (style, active) {
        (TabStyle::Segmented, true) => (theme.surface_visual(SurfaceRole::Control), p.text_primary),
        (TabStyle::Segmented, false) => (bg_vis(Color::TRANSPARENT, r), p.text_secondary),
        (_, true) => (bg_vis(p.control_subtle, r), p.text_primary),
        (_, false) => (bg_vis(Color::TRANSPARENT, r), p.text_muted),
    }
}

const fn tab_text_role(style: TabStyle) -> TextRole {
    match style {
        TabStyle::CompactPanel => TextRole::CompactLabel,
        TabStyle::Underline | TabStyle::Segmented => TextRole::ControlLabel,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_tab_item(
    window: &mut Window,
    theme: &Theme,
    style: TabStyle,
    tab: NodeId,
    label: NodeId,
    ind: Option<NodeId>,
    active: bool,
    disabled: bool,
    animate_ind: bool,
) {
    if !window.is_alive(tab) {
        return;
    }
    let (mut vis, fg) = tab_visual(theme, style, active);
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
        let st = build_button_state_style(theme, rest_bg, None);
        window.set_state_style(tab, st);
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
        c.style_override = Some(theme.text_style(tab_text_role(style), fg));
        c.version = c.version.wrapping_add(1);
        window.set_text_content_paint_only(label, c);
    }
    if let Some(ind_node) = ind
        && window.is_alive(ind_node)
    {
        let bg = if active {
            theme.palette.accent
        } else {
            Color::TRANSPARENT
        };
        let _ = window.set_visual_style(ind_node, bg_vis(bg, px(1.0)));
        if active && animate_ind {
            window.animate_scalar(
                Some(ind_node),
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
            window.cancel_node_animations(ind_node);
        }
    }
}

#[derive(Clone, Debug)]
pub struct TabBarHandle {
    root: NodeId,
    style: TabStyle,
    tabs: Vec<NodeId>,
    labels: Vec<NodeId>,
    indicators: Vec<Option<NodeId>>,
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
            self.style,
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
            self.style,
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
                self.style,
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
        style: TabStyle = TabStyle::Underline,
        disabled: bool = false,
    }
    new(items: Vec<TabItem> => items: Vec<TabItem> = items, active: usize => active: usize = active)
    setters {
        const style: TabStyle;
        const disabled: bool;
    }
}

impl TabBar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> TabBarHandle {
        let sp = ctx.theme.spacing;
        let bar = match self.style {
            TabStyle::Segmented => ctx.mount_surface(
                parent,
                SurfaceRole::SectionCard,
                row_c(sp.xxs.0).padding(LogicalEdges::all(sp.xxs)),
            ),
            TabStyle::Underline | TabStyle::CompactPanel => {
                ctx.mount_box_plain(parent, row_c(sp.xs.0).width_percent(1.0))
            }
        };
        ctx.set_a11y(bar, accesskit::Role::TabList, "tabs", None);
        let h = match self.style {
            TabStyle::CompactPanel | TabStyle::Segmented => ControlSize::Xs.height(),
            TabStyle::Underline => ControlSize::Sm.height(),
        };
        let p = ctx.theme.palette;
        let active_idx = if self.items.is_empty() {
            0
        } else {
            self.active.min(self.items.len() - 1)
        };
        let mut tabs = Vec::with_capacity(self.items.len());
        let mut labels = Vec::with_capacity(self.items.len());
        let mut indicators = Vec::with_capacity(self.items.len());
        let role = tab_text_role(self.style);
        for (idx, item) in self.items.iter().enumerate() {
            let active = idx == active_idx;
            let (mut vis, fg) = tab_visual(&ctx.theme, self.style, active);
            let rest_bg = vis.background;
            if self.disabled {
                vis = vis.with_opacity(0.45);
            }
            let tab = ctx.mount_box(
                bar,
                ls().column()
                    .height(h)
                    .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                    .justify_between()
                    .align_center(),
                vis,
            );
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
            let row = ctx.mount_box_plain(tab, row_c(0.0).flex_grow(1.0));
            ctx.set_pointer_transparent(row);
            let lbl = ctx.text(row, item.label.clone(), role, fg);
            ctx.set_pointer_transparent(lbl);
            let ind = if matches!(self.style, TabStyle::Underline) {
                let ind_bg = if active { p.accent } else { Color::TRANSPARENT };
                let ind_node = ctx.box_bg(
                    tab,
                    ls().width_percent(1.0).height(px(2.0)),
                    ind_bg,
                    px(1.0),
                );
                ctx.set_pointer_transparent(ind_node);
                if active {
                    ctx.window.animate_scalar(
                        Some(ind_node),
                        PropertyKind::ScaleX,
                        0.4,
                        1.0,
                        TransitionCurve::Timed {
                            duration_s: ctx.theme.motion.hover_duration_s,
                            easing: Easing::EaseOut,
                            repeat: RepeatMode::Once,
                        },
                        0.0,
                    );
                }
                Some(ind_node)
            } else {
                None
            };
            tabs.push(tab);
            labels.push(lbl);
            indicators.push(ind);
        }
        TabBarHandle {
            root: bar,
            style: self.style,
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
