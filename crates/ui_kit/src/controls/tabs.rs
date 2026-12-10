use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui_core::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    controls::{Badge, BadgeTone},
    kit::{ContentBox, UiContext, attach_button_motion, wire_click_handler},
    theme::{SurfaceRole, TextRole},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabStyle {
    #[default]
    Underline,
    Segmented,
    CompactPanel,
}

#[derive(Clone, Debug)]
pub struct TabItem {
    pub id: SmolStr,
    pub label: SmolStr,
    pub badge: Option<SmolStr>,
}

impl TabItem {
    pub fn new(id: impl Into<SmolStr>, label: impl Into<SmolStr>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            badge: None,
        }
    }

    pub fn badge(mut self, badge: impl Into<SmolStr>) -> Self {
        self.badge = Some(badge.into());
        self
    }
}

pub struct TabBar {
    pub items: Vec<TabItem>,
    pub active: usize,
    pub style: TabStyle,
}

impl TabBar {
    pub fn new(items: Vec<TabItem>, active: usize) -> Self {
        Self {
            items,
            active,
            style: TabStyle::Underline,
        }
    }

    pub const fn style(mut self, style: TabStyle) -> Self {
        self.style = style;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, Vec<NodeId>) {
        let bar = match self.style {
            TabStyle::Segmented => ContentBox::new()
                .layout(
                    LayoutStyle::default()
                        .row()
                        .padding(LogicalEdges::all(px(2.0)))
                        .gap(px(2.0), px(0.0))
                        .align_center(),
                )
                .mount(ctx, parent),
            TabStyle::Underline | TabStyle::CompactPanel => ctx.mount_box(
                parent,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .gap(px(4.0), px(0.0)),
                VisualStyle::default(),
            ),
        };
        ctx.set_a11y(
            bar,
            accesskit::Role::TabList,
            SmolStr::new_static("tabs"),
            None,
        );

        let mut tab_nodes = Vec::with_capacity(self.items.len());
        let h = match self.style {
            TabStyle::CompactPanel => px(24.0),
            TabStyle::Segmented => ctx.theme.density.control_xs,
            TabStyle::Underline => ctx.theme.density.control_sm,
        };
        for (idx, item) in self.items.iter().enumerate() {
            let is_active = idx == self.active;
            let (vis, fg) = match (self.style, is_active) {
                (TabStyle::Segmented, true) => (
                    ctx.theme.surface_visual(SurfaceRole::Control),
                    ctx.theme.palette.text_primary,
                ),
                (TabStyle::Segmented, false) => (
                    VisualStyle::default().with_radius(ctx.theme.radius.control),
                    ctx.theme.palette.text_secondary,
                ),
                (TabStyle::Underline | TabStyle::CompactPanel, true) => (
                    VisualStyle::default()
                        .with_background(ctx.theme.palette.control_subtle)
                        .with_radius(ctx.theme.radius.control),
                    ctx.theme.palette.text_primary,
                ),
                (TabStyle::Underline | TabStyle::CompactPanel, false) => (
                    VisualStyle::default().with_radius(ctx.theme.radius.control),
                    ctx.theme.palette.text_muted,
                ),
            };
            let rest_bg = vis.background;
            let has_rim = vis.rim.is_some();
            let rest_border = vis.rim.map(|rim| rim.bottom_hairline);

            let tab = ctx.mount_box(
                bar,
                LayoutStyle::default()
                    .column()
                    .height(h)
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .justify_between()
                    .align_center(),
                vis,
            );
            ctx.set_a11y(tab, accesskit::Role::Tab, item.label.clone(), None);
            ctx.set_focusable(tab, FocusPolicy::TabStop);
            ctx.set_cursor(tab, Cursor::Pointer);
            attach_button_motion(ctx, tab, rest_bg, rest_border, has_rim, false);

            let content_row = ctx.mount_box(
                tab,
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .align_center()
                    .gap(px(5.0), px(0.0)),
                VisualStyle::default(),
            );
            ctx.mount_text(
                content_row,
                item.label.clone(),
                TextRole::Label,
                fg,
                LayoutStyle::default(),
            );
            if let Some(badge) = &item.badge {
                Badge::new(badge.clone())
                    .tone(if is_active {
                        BadgeTone::Accent
                    } else {
                        BadgeTone::Neutral
                    })
                    .mount(ctx, content_row);
            }
            if matches!(self.style, TabStyle::Underline) && is_active {
                let indicator = ctx.mount_box(
                    tab,
                    LayoutStyle::default().width_percent(1.0).height(px(2.0)),
                    VisualStyle::default()
                        .with_background(ctx.theme.palette.accent)
                        .with_radius(px(1.0)),
                );
                ctx.window.timeline.start_scalar(
                    Some(indicator),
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
            tab_nodes.push(tab);
        }
        (bar, tab_nodes)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: impl FnMut(usize) + 'static,
    ) -> (NodeId, Vec<NodeId>) {
        self.mount_with_boxed(ctx, parent, Box::new(on_select))
    }

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: Box<dyn FnMut(usize)>,
    ) -> (NodeId, Vec<NodeId>) {
        let (bar, tab_nodes) = self.mount(ctx, parent);
        let shared = Rc::new(RefCell::new(on_select));
        let count = tab_nodes.len();
        let current = self.active;
        for (idx, &node) in tab_nodes.iter().enumerate() {
            let cb = Rc::clone(&shared);
            wire_click_handler(ctx, node, false, move || {
                (cb.borrow_mut())(idx);
            });
        }
        if count > 1 {
            let cb = Rc::clone(&shared);
            ctx.window
                .interaction
                .on_event(bar, EventPhase::Bubble, move |ev, _| {
                    if let RoutedEvent::KeyDown {
                        key, repeat: false, ..
                    } = ev.event
                    {
                        let next = match key {
                            KeyCode::ArrowRight => Some((current + 1) % count),
                            KeyCode::ArrowLeft => Some((current + count - 1) % count),
                            KeyCode::Home => Some(0),
                            KeyCode::End => Some(count - 1),
                            _ => None,
                        };
                        if let Some(n) = next {
                            (cb.borrow_mut())(n);
                            return Propagation::Stop;
                        }
                    }
                    Propagation::Continue
                });
        }
        (bar, tab_nodes)
    }
}
