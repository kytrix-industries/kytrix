use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui_core::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    math::{LogicalEdges, px},
    style::Cursor,
    tree::NodeId,
};

use crate::{
    kit::{
        context::{UiContext, bg_vis, ls, row_c},
        interactive::{attach_button_motion, wire_click_handler, wire_roving_keys},
        surface::ContentBox,
    },
    theme::{SurfaceRole, TextRole},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabStyle {
    #[default]
    Underline,
    Segmented,
    CompactPanel,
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
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, Vec<NodeId>) {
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
        let (p, r) = (ctx.theme.palette, ctx.theme.radius.control);
        let nodes = self
            .items
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                let active = idx == self.active;
                let (vis, fg) = match (self.style, active) {
                    (TabStyle::Segmented, true) => (
                        ctx.theme.surface_visual(SurfaceRole::Control),
                        p.text_primary,
                    ),
                    (TabStyle::Segmented, false) => (
                        bg_vis(ui_core::color::Color::TRANSPARENT, r),
                        p.text_secondary,
                    ),
                    (_, true) => (bg_vis(p.control_subtle, r), p.text_primary),
                    (_, false) => (bg_vis(ui_core::color::Color::TRANSPARENT, r), p.text_muted),
                };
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
                ctx.text(row, item.label.clone(), TextRole::Label, fg);
                if matches!(self.style, TabStyle::Underline) && active {
                    let ind = ctx.box_bg(
                        tab,
                        ls().width_percent(1.0).height(px(2.0)),
                        p.accent,
                        px(1.0),
                    );
                    ctx.window.timeline.start_scalar(
                        Some(ind),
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
                tab
            })
            .collect();
        (bar, nodes)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: impl FnMut(usize) + 'static,
    ) -> (NodeId, Vec<NodeId>) {
        let (bar, nodes) = self.mount(ctx, parent);
        let shared: Rc<RefCell<dyn FnMut(usize)>> = Rc::new(RefCell::new(on_select));
        for (idx, &node) in nodes.iter().enumerate() {
            let cb = Rc::clone(&shared);
            wire_click_handler(ctx, node, false, move || (cb.borrow_mut())(idx));
        }
        wire_roving_keys(ctx, bar, nodes.len(), self.active, shared);
        (bar, nodes)
    }
}
