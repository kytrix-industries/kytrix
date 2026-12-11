use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;
use ui_core::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    color::{Color, ColorSpace},
    math::{LogicalEdges, px},
    style::{Cursor, VisualStyle},
    tree::{DirtyFlags, NodeId},
};

use crate::{
    kit::{
        context::{UiContext, bg_vis, ls, row_c},
        interactive::{
            attach_button_motion, build_button_state_style, wire_click_handler, wire_roving_keys,
        },
        surface::ContentBox,
    },
    theme::{SurfaceRole, TextRole, Theme},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabStyle {
    #[default]
    Underline,
    Segmented,
    CompactPanel,
}

fn tab_visual(theme: &Theme, style: TabStyle, active: bool) -> (VisualStyle, Color) {
    let (p, r) = (theme.palette, theme.radius.control);
    match (style, active) {
        (TabStyle::Segmented, true) => (theme.surface_visual(SurfaceRole::Control), p.text_primary),
        (TabStyle::Segmented, false) => (bg_vis(Color::TRANSPARENT, r), p.text_secondary),
        (_, true) => (bg_vis(p.control_subtle, r), p.text_primary),
        (_, false) => (bg_vis(Color::TRANSPARENT, r), p.text_muted),
    }
}

fn apply_tab_item(
    window: &mut Window,
    theme: &Theme,
    style: TabStyle,
    tab: NodeId,
    label: NodeId,
    ind: Option<NodeId>,
    active: bool,
    animate_ind: bool,
) {
    if !window.tree.is_alive(tab) {
        return;
    }
    let (vis, fg) = tab_visual(theme, style, active);
    let (rest_bg, has_rim, rest_b) = (
        vis.background,
        vis.rim.is_some(),
        vis.rim.map(|rm| rm.bottom_hairline),
    );
    let _ = window.tree.set_visual_style(tab, Arc::new(vis));
    let st = build_button_state_style(theme, rest_bg, rest_b, has_rim);
    window.set_state_style(tab, st);
    let cur = window.timeline.node_motion(tab);
    window.timeline.start_color(
        Some(tab),
        PropertyKind::Fill,
        cur.fill.unwrap_or(rest_bg),
        rest_bg,
        ColorSpace::Oklab,
        theme.motion.hover_duration_s,
        Easing::EaseOut,
        RepeatMode::Once,
        0.0,
    );
    if let Some(mut c) = window.texts.get(label).cloned() {
        let mut ts = c
            .style_override
            .unwrap_or_else(|| theme.text_style(TextRole::Label, fg));
        ts.color = fg;
        c.style_override = Some(ts);
        c.version = c.version.wrapping_add(1);
        window.texts.set(label, c);
        window.tree.mark_dirty(label, DirtyFlags::PAINT);
    }
    if let Some(ind_node) = ind
        && window.tree.is_alive(ind_node)
    {
        let bg = if active {
            theme.palette.accent
        } else {
            Color::TRANSPARENT
        };
        let _ = window
            .tree
            .set_visual_style(ind_node, Arc::new(bg_vis(bg, px(1.0))));
        if active && animate_ind {
            window.timeline.start_scalar(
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
            window.timeline.cancel_node(ind_node);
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

    pub fn set_active(&mut self, window: &mut Window, active: usize, theme: &Theme) -> bool {
        if self.tabs.is_empty() || !window.tree.is_alive(self.root) {
            return false;
        }
        let next = active.min(self.tabs.len() - 1);
        let prev = self.active.get();
        if prev == next {
            return false;
        }
        self.active.set(next);
        if prev < self.tabs.len() {
            apply_tab_item(
                window,
                theme,
                self.style,
                self.tabs[prev],
                self.labels[prev],
                self.indicators[prev],
                false,
                false,
            );
        }
        apply_tab_item(
            window,
            theme,
            self.style,
            self.tabs[next],
            self.labels[next],
            self.indicators[next],
            true,
            true,
        );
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
    pub struct TabBar { style: TabStyle = TabStyle::Underline }
    new(items: Vec<TabItem> => items: Vec<TabItem> = items, active: usize => active: usize = active)
    setters { const style: TabStyle; }
}

impl TabBar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> TabBarHandle {
        let bar = match self.style {
            TabStyle::Segmented => ContentBox::new()
                .layout(row_c(2.0).padding(LogicalEdges::all(px(2.0))))
                .mount(ctx, parent),
            TabStyle::Underline | TabStyle::CompactPanel => {
                ctx.mount_box_plain(parent, row_c(4.0).width_percent(1.0))
            }
        };
        ctx.set_a11y(bar, accesskit::Role::TabList, "tabs", None);
        let h = match self.style {
            TabStyle::CompactPanel => px(24.0),
            TabStyle::Segmented => ctx.theme.density.control_xs,
            TabStyle::Underline => ctx.theme.density.control_sm,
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
        for (idx, item) in self.items.iter().enumerate() {
            let active = idx == active_idx;
            let (vis, fg) = tab_visual(&ctx.theme, self.style, active);
            let (rest_bg, has_rim, rest_b) = (
                vis.background,
                vis.rim.is_some(),
                vis.rim.map(|rm| rm.bottom_hairline),
            );
            let tab = ctx.mount_box(
                bar,
                ls().column()
                    .height(h)
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .justify_between()
                    .align_center(),
                vis,
            );
            ctx.configure_interactive(
                tab,
                accesskit::Role::Tab,
                item.label.clone(),
                None,
                false,
                Cursor::Pointer,
            );
            attach_button_motion(ctx, tab, rest_bg, rest_b, has_rim, false);
            let row = ctx.mount_box_plain(tab, row_c(0.0).flex_grow(1.0));
            let lbl = ctx.text(row, item.label.clone(), TextRole::Label, fg);
            let ind = if matches!(self.style, TabStyle::Underline) {
                let ind_bg = if active { p.accent } else { Color::TRANSPARENT };
                let ind_node = ctx.box_bg(
                    tab,
                    ls().width_percent(1.0).height(px(2.0)),
                    ind_bg,
                    px(1.0),
                );
                if active {
                    ctx.window.timeline.start_scalar(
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
        }
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: impl FnMut(usize) + 'static,
    ) -> TabBarHandle {
        let handle = self.mount(ctx, parent);
        let shared: Rc<RefCell<dyn FnMut(usize)>> = Rc::new(RefCell::new(on_select));
        for (idx, &node) in handle.tabs.iter().enumerate() {
            let cb = Rc::clone(&shared);
            wire_click_handler(ctx, node, false, move || (cb.borrow_mut())(idx));
        }
        wire_roving_keys(
            ctx,
            handle.root,
            handle.tabs.len(),
            Rc::clone(&handle.active),
            shared,
        );
        handle
    }
}
